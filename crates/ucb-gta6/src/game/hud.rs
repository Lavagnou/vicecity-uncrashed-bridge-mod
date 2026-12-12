// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's HUD off the screen during a flight (`docs/re-notes.md` § 18): each frame the
//! game draws the movie components of its UI draw list; the mod takes the HUD's ones off that
//! list with the game's own function, checks again twice a second (the game puts them back
//! when that part of its UI comes back), and registers them again at landing.
//!
//! The names of the components on screen are logged when they change, to find the ones still
//! drawn over the drone's image.

use std::time::{Duration, Instant};

use crate::game::addresses::{
    LOCK_ENTER, LOCK_ENTER_CODE, LOCK_LEAVE, LOCK_LEAVE_CODE, UI_COMPONENT_NAME,
    UI_COMPONENT_REGISTER_FLAG, UI_DRAW_LIST, UI_DRAW_LIST_LOCK, UI_DRAW_REGISTER,
    UI_DRAW_REGISTER_CODE, UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE, UI_MOVIE_COMPONENT_VTABLE,
};
use crate::image::TitleImage;

/// The game's components hidden during a flight.
pub const HIDDEN: &[&str] = &["hud", "minimap"];
/// How often the draw list is checked during a flight.
pub const CHECK_EVERY: Duration = Duration::from_millis(500);
/// Components read from the list at most (a corrupt count reads no further).
const MAX_ITEMS: usize = 256;
/// Bytes of a component's name read at most.
const MAX_NAME: usize = 64;

/// `void Enter(lock)` / `void Leave(lock)`.
pub type LockFn = unsafe extern "system" fn(usize);
/// `void Register(component, u8 flag)`.
pub type RegisterFn = unsafe extern "system" fn(usize, u8);
/// `void Unregister(component)`.
pub type UnregisterFn = unsafe extern "system" fn(usize);

/// A component the mod took off the screen.
#[derive(Clone, Debug, PartialEq)]
struct Hidden {
    component: usize,
    flag: u8,
    name: String,
}

/// The game's UI draw list, and what the mod hid from it.
#[derive(Debug)]
pub struct Hud {
    list: usize,
    lock: usize,
    vtable: usize,
    enter: LockFn,
    leave: LockFn,
    register: RegisterFn,
    unregister: UnregisterFn,
    hidden: Vec<Hidden>,
    next_check: Option<Instant>,
    /// The names on screen at the last check.
    seen: Vec<String>,
}

/// The name at `ptr` (NUL-terminated), at most [`MAX_NAME`] bytes; empty if null.
///
/// # Safety
/// `ptr` is null or points to readable bytes up to a NUL or [`MAX_NAME`] bytes.
unsafe fn c_name(ptr: usize) -> String {
    if ptr == 0 {
        return String::new();
    }
    let mut bytes = Vec::new();
    for i in 0..MAX_NAME {
        // SAFETY: caller's contract.
        let b = unsafe { ((ptr + i) as *const u8).read() };
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Hud {
    /// The draw list and its functions, if their code is the expected one.
    ///
    /// # Safety
    /// `image` is this process's game image.
    #[must_use]
    pub unsafe fn find(image: &TitleImage) -> Option<Hud> {
        // SAFETY: the image is mapped (caller's contract).
        let ok = unsafe {
            image.holds(UI_DRAW_REGISTER, UI_DRAW_REGISTER_CODE)
                && image.holds(UI_DRAW_UNREGISTER, UI_DRAW_UNREGISTER_CODE)
                && image.holds(LOCK_ENTER, LOCK_ENTER_CODE)
                && image.holds(LOCK_LEAVE, LOCK_LEAVE_CODE)
        };
        if !ok {
            return None;
        }
        // SAFETY: the game's functions, their code checked above.
        unsafe {
            Some(Hud {
                list: image.va(UI_DRAW_LIST),
                lock: image.va(UI_DRAW_LIST_LOCK),
                vtable: image.va(UI_MOVIE_COMPONENT_VTABLE),
                enter: std::mem::transmute::<usize, LockFn>(image.va(LOCK_ENTER)),
                leave: std::mem::transmute::<usize, LockFn>(image.va(LOCK_LEAVE)),
                register: std::mem::transmute::<usize, RegisterFn>(image.va(UI_DRAW_REGISTER)),
                unregister: std::mem::transmute::<usize, UnregisterFn>(
                    image.va(UI_DRAW_UNREGISTER),
                ),
                hidden: Vec::new(),
                next_check: None,
                seen: Vec::new(),
            })
        }
    }

    /// The movie components on the list (with the lock held): (component, name), in order.
    ///
    /// # Safety
    /// The lock is held; `list` is the game's draw list (or a test's).
    unsafe fn listed(&self) -> Vec<(usize, String)> {
        // SAFETY: caller's contract: `{u32 capacity, u32 count, items}`.
        let (count, items) = unsafe {
            (
                ((self.list + 4) as *const u32).read_volatile() as usize,
                ((self.list + 8) as *const usize).read_volatile(),
            )
        };
        if items == 0 {
            return Vec::new();
        }
        (0..count.min(MAX_ITEMS))
            .filter_map(|i| {
                // SAFETY: `count` items (caller's contract).
                let c = unsafe { (items as *const usize).add(i).read_volatile() };
                // SAFETY: a component's first word is its class; only movie components read on.
                if c == 0 || unsafe { (c as *const usize).read_volatile() } != self.vtable {
                    return None;
                }
                // SAFETY: a movie component: its name is a C string of the game's UI data.
                let name = unsafe { c_name(((c + UI_COMPONENT_NAME) as *const usize).read()) };
                Some((c, name))
            })
            .collect()
    }

    /// The components on screen now: (component, name).
    ///
    /// # Safety
    /// On the game's update thread.
    unsafe fn on_screen(&self) -> Vec<(usize, String)> {
        // SAFETY: the game's lock functions on its own lock; the list read under it.
        unsafe {
            (self.enter)(self.lock);
            let listed = self.listed();
            (self.leave)(self.lock);
            listed
        }
    }

    /// During a flight (every frame): the HUD's components off the screen, checked every
    /// [`CHECK_EVERY`].
    ///
    /// # Safety
    /// On the game's update thread.
    pub unsafe fn hide(&mut self, now: Instant) {
        if self.next_check.is_some_and(|t| now < t) {
            return;
        }
        self.next_check = Some(now + CHECK_EVERY);
        // SAFETY: caller's contract.
        let shown = unsafe { self.on_screen() };
        let names: Vec<String> = shown.iter().map(|(_, n)| n.clone()).collect();
        if names != self.seen {
            tracing::info!(target: "hud", "game UI on screen: {}", names.join(", "));
            self.seen = names;
        }
        for (component, name) in shown {
            if !HIDDEN.contains(&name.as_str()) {
                continue;
            }
            // SAFETY: a movie component just read from the list.
            let flag = unsafe { ((component + UI_COMPONENT_REGISTER_FLAG) as *const u8).read() };
            // SAFETY: the game's own function; it takes the list's lock itself.
            unsafe { (self.unregister)(component) };
            if !self.hidden.iter().any(|h| h.component == component) {
                tracing::info!(target: "hud", "game UI \"{name}\" hidden while flying");
                self.hidden.push(Hidden {
                    component,
                    flag,
                    name,
                });
            }
        }
    }

    /// At landing (or after a panic): every component the mod hid is drawn again, if it is
    /// still a movie component and not already back.
    ///
    /// # Safety
    /// On the game's update thread.
    pub unsafe fn show(&mut self) {
        self.next_check = None;
        self.seen.clear();
        if self.hidden.is_empty() {
            return;
        }
        // SAFETY: the game's lock; the list read under it, so a component is never added twice.
        unsafe {
            (self.enter)(self.lock);
            let listed = self.listed();
            // every one hidden comes back (the game draws several under one name: four "hud",
            // two "minimap"), if it is still that component and the game did not put it back
            for h in self.hidden.drain(..) {
                let same = (h.component as *const usize).read_volatile() == self.vtable
                    && c_name(((h.component + UI_COMPONENT_NAME) as *const usize).read()) == h.name;
                let listed_already = listed.iter().any(|(c, _)| *c == h.component);
                if same && !listed_already {
                    (self.register)(h.component, h.flag);
                    tracing::info!(target: "hud", "game UI \"{}\" shown again", h.name);
                } else {
                    tracing::warn!(target: "hud", "game UI \"{}\" not shown again: {}", h.name,
                        if same { "already back" } else { "no longer that component" });
                }
            }
            (self.leave)(self.lock);
        }
    }

    /// A load during the flight: the components hidden are forgotten, never registered again
    /// (the game builds its UI again; the old ones may be freed).
    pub fn forget(&mut self) {
        if !self.hidden.is_empty() {
            tracing::info!(target: "hud", "load: {} hidden game UI left to the game", self.hidden.len());
        }
        self.hidden.clear();
        self.next_check = None;
        self.seen.clear();
    }

    /// Components the mod holds off the screen.
    #[must_use]
    pub fn hidden(&self) -> usize {
        self.hidden.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const VTABLE: usize = 0x1_4600_0000;

    /// A fake movie component: class, then zeros, the name pointer and the flag at their offsets.
    fn component(name: &'static [u8], flag: u8) -> Box<[u8; 208]> {
        let mut c = Box::new([0u8; 208]);
        c[..8].copy_from_slice(&VTABLE.to_le_bytes());
        c[UI_COMPONENT_NAME..UI_COMPONENT_NAME + 8]
            .copy_from_slice(&(name.as_ptr() as usize).to_le_bytes());
        c[UI_COMPONENT_REGISTER_FLAG] = flag;
        c
    }

    /// The fake list's items, edited by the fake register / unregister.
    static ITEMS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    /// The `{capacity, count, items}` header the reader sees (rebuilt after each change).
    static HEADER: Mutex<[usize; 2]> = Mutex::new([0; 2]);
    static LOCKS: Mutex<i32> = Mutex::new(0);
    static REGISTERED: Mutex<Vec<(usize, u8)>> = Mutex::new(Vec::new());
    /// Tests share the fake list: one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn publish() {
        let items = ITEMS.lock().unwrap();
        let mut h = HEADER.lock().unwrap();
        h[0] = items.len() << 32 | items.len();
        h[1] = items.as_ptr() as usize;
    }

    unsafe extern "system" fn enter(_: usize) {
        *LOCKS.lock().unwrap() += 1;
    }
    unsafe extern "system" fn leave(_: usize) {
        *LOCKS.lock().unwrap() -= 1;
    }
    unsafe extern "system" fn register(c: usize, flag: u8) {
        ITEMS.lock().unwrap().push(c);
        REGISTERED.lock().unwrap().push((c, flag));
        publish();
    }
    unsafe extern "system" fn unregister(c: usize) {
        ITEMS.lock().unwrap().retain(|&x| x != c);
        publish();
    }

    fn hud() -> Hud {
        Hud {
            list: HEADER.lock().unwrap().as_ptr() as usize,
            lock: 0,
            vtable: VTABLE,
            enter,
            leave,
            register,
            unregister,
            hidden: Vec::new(),
            next_check: None,
            seen: Vec::new(),
        }
    }

    fn start(items: &[usize]) {
        *ITEMS.lock().unwrap() = items.to_vec();
        REGISTERED.lock().unwrap().clear();
        publish();
    }

    #[test]
    fn hud_and_minimap_off_while_flying_then_back() {
        let _one = SERIAL.lock().unwrap();
        let hud_c = component(b"hud\0", 1);
        let map_c = component(b"minimap\0", 0);
        let menu_c = component(b"pause_menu\0", 0);
        let other_class = Box::new([0u8; 208]);
        let at = |c: &[u8; 208]| c.as_ptr() as usize;
        start(&[at(&hud_c), at(&menu_c), at(&map_c), at(&other_class)]);
        let mut h = hud();
        let t0 = Instant::now();
        unsafe { h.hide(t0) };
        assert_eq!(*ITEMS.lock().unwrap(), vec![at(&menu_c), at(&other_class)]);
        assert_eq!(h.hidden(), 2);
        assert_eq!(
            h.seen,
            vec!["hud", "pause_menu", "minimap"],
            "other classes unnamed"
        );
        assert_eq!(*LOCKS.lock().unwrap(), 0, "lock balanced");
        // the game shows its HUD again: off again at the next check, not before
        unsafe { register(at(&hud_c), 1) };
        unsafe { h.hide(t0 + Duration::from_millis(100)) };
        assert!(ITEMS.lock().unwrap().contains(&at(&hud_c)));
        unsafe { h.hide(t0 + CHECK_EVERY) };
        assert!(!ITEMS.lock().unwrap().contains(&at(&hud_c)));
        assert_eq!(h.hidden(), 2, "remembered once");
        REGISTERED.lock().unwrap().clear();
        unsafe { h.show() };
        assert_eq!(
            *REGISTERED.lock().unwrap(),
            vec![(at(&hud_c), 1), (at(&map_c), 0)],
            "each with its own flag"
        );
        assert_eq!(h.hidden(), 0);
        assert_eq!(*LOCKS.lock().unwrap(), 0);
    }

    /// At landing a component already back, or no longer a movie component, is left alone.
    #[test]
    fn show_skips_what_is_back_or_gone() {
        let _one = SERIAL.lock().unwrap();
        let hud_c = component(b"hud\0", 0);
        let mut map_c = component(b"minimap\0", 0);
        let at = |c: &[u8; 208]| c.as_ptr() as usize;
        start(&[at(&hud_c), at(&map_c)]);
        let mut h = hud();
        unsafe { h.hide(Instant::now()) };
        unsafe { register(at(&hud_c), 0) };
        map_c[..8].copy_from_slice(&0usize.to_le_bytes());
        REGISTERED.lock().unwrap().clear();
        unsafe { h.show() };
        assert!(REGISTERED.lock().unwrap().is_empty());
    }

    /// A load during the flight: the game builds its UI again; the old components are
    /// forgotten, never registered again (they may be freed).
    #[test]
    fn forgotten_after_a_load() {
        let _one = SERIAL.lock().unwrap();
        let hud_c = component(b"hud ", 0);
        let at = |c: &[u8; 208]| c.as_ptr() as usize;
        start(&[at(&hud_c)]);
        let mut h = hud();
        unsafe { h.hide(Instant::now()) };
        h.forget();
        assert_eq!(h.hidden(), 0);
        unsafe { h.show() };
        assert!(REGISTERED.lock().unwrap().is_empty());
    }

    /// At landing, every component hidden comes back, even several under one name (the game
    /// draws four "hud" and two "minimap" at once: 2026-12-12 log), and a hidden address that
    /// now holds another component is left alone.
    #[test]
    fn show_registers_every_hidden_component() {
        let _one = SERIAL.lock().unwrap();
        let huds: Vec<_> = (0..4).map(|i| component(b"hud\0", i)).collect();
        let maps: Vec<_> = (0..2).map(|_| component(b"minimap\0", 0)).collect();
        let mut gone = component(b"minimap\0", 0);
        let at = |c: &[u8; 208]| c.as_ptr() as usize;
        start(&[
            at(&huds[0]),
            at(&huds[1]),
            at(&maps[0]),
            at(&huds[2]),
            at(&maps[1]),
            at(&huds[3]),
            at(&gone),
        ]);
        let mut h = hud();
        unsafe { h.hide(Instant::now()) };
        assert_eq!(h.hidden(), 7);
        assert!(ITEMS.lock().unwrap().is_empty());
        // that minimap's memory now holds another screen
        static OTHER: &[u8] = b"pause_menu\0";
        gone[UI_COMPONENT_NAME..UI_COMPONENT_NAME + 8]
            .copy_from_slice(&(OTHER.as_ptr() as usize).to_le_bytes());
        REGISTERED.lock().unwrap().clear();
        unsafe { h.show() };
        assert_eq!(
            *REGISTERED.lock().unwrap(),
            vec![
                (at(&huds[0]), 0),
                (at(&huds[1]), 1),
                (at(&maps[0]), 0),
                (at(&huds[2]), 2),
                (at(&maps[1]), 0),
                (at(&huds[3]), 3),
            ],
            "all of them, in the order hidden"
        );
        assert_eq!(h.hidden(), 0);
        assert_eq!(*LOCKS.lock().unwrap(), 0);
    }

    /// A component the game put back itself before landing is not registered twice, while the
    /// other one under its name still comes back.
    #[test]
    fn show_skips_only_the_component_already_back() {
        let _one = SERIAL.lock().unwrap();
        let a = component(b"hud\0", 0);
        let b = component(b"hud\0", 0);
        let at = |c: &[u8; 208]| c.as_ptr() as usize;
        start(&[at(&a), at(&b)]);
        let mut h = hud();
        unsafe { h.hide(Instant::now()) };
        unsafe { register(at(&a), 0) };
        REGISTERED.lock().unwrap().clear();
        unsafe { h.show() };
        assert_eq!(*REGISTERED.lock().unwrap(), vec![(at(&b), 0)]);
    }

    #[test]
    fn other_code_is_refused() {
        let mem = vec![0u8; 0x0800_0000];
        let image = TitleImage {
            base: mem.as_ptr() as usize,
            size: mem.len(),
        };
        assert!(unsafe { Hud::find(&image) }.is_none());
    }
}
