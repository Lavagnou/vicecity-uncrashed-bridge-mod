// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's streaming focus (`docs/re-notes.md` § 17): the point the world (map, collisions,
//! population) streams around, instead of the player. During a flight it follows the drone,
//! so the character can stay where they stood; at landing (or after a panic) it goes back to
//! the player.
//!
//! The game's own two functions are called, each checked by its bytes first (both write the
//! focus global, whose address is in those bytes).

use glam::DVec3;

use crate::game::addresses::{
    FOCUS_CLEAR, FOCUS_CLEAR_CODE, FOCUS_SET, FOCUS_SET_CODE, FOCUS_STATE,
};
use crate::image::TitleImage;

/// Focus mode: streaming around a position.
pub const MODE_POSITION: u32 = 2;
/// The velocity passed to the game (it streams ahead of a moving focus) stays below this (m/s).
pub const MAX_SPEED_M_S: f64 = 150.0;

/// A point or a velocity as the game takes it (16-aligned, 4th component unused).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Float4(pub [f32; 4]);

/// `void SetFocusPosAndVel(const float4* pos, const float4* vel)`.
pub type SetFocus = unsafe extern "system" fn(*const Float4, *const Float4);
/// `void ClearFocus()`.
pub type ClearFocus = unsafe extern "system" fn();

/// The game's arguments for a focus at `pos` (absolute) moving at `vel` (m/s); `None` if the
/// point is not finite. An unknown velocity is zero, a huge one is capped.
#[must_use]
pub fn focus_args(pos: DVec3, vel: DVec3) -> Option<(Float4, Float4)> {
    if !pos.is_finite() {
        return None;
    }
    let vel = if vel.is_finite() {
        vel.clamp_length_max(MAX_SPEED_M_S)
    } else {
        DVec3::ZERO
    };
    let f4 = |v: DVec3| Float4([v.x as f32, v.y as f32, v.z as f32, 0.0]);
    Some((f4(pos), f4(vel)))
}

/// The game's streaming focus.
#[derive(Debug)]
pub struct StreamFocus {
    set: SetFocus,
    clear: ClearFocus,
    /// Address of the focus global (its `u32` mode first).
    state: usize,
    /// The mod set the focus and has not given it back yet.
    following: bool,
}

impl StreamFocus {
    /// The game's focus functions, if their code is the expected one.
    ///
    /// # Safety
    /// `image` is this process's game image.
    #[must_use]
    pub unsafe fn find(image: &TitleImage) -> Option<StreamFocus> {
        // SAFETY: the image is mapped (caller's contract).
        let ok = unsafe {
            image.holds(FOCUS_SET, FOCUS_SET_CODE) && image.holds(FOCUS_CLEAR, FOCUS_CLEAR_CODE)
        };
        if !ok {
            return None;
        }
        // SAFETY: the game's two functions, their code checked above.
        let (set, clear) = unsafe {
            (
                std::mem::transmute::<usize, SetFocus>(image.va(FOCUS_SET)),
                std::mem::transmute::<usize, ClearFocus>(image.va(FOCUS_CLEAR)),
            )
        };
        Some(StreamFocus {
            set,
            clear,
            state: image.va(FOCUS_STATE),
            following: false,
        })
    }

    /// The world streams around `pos` (absolute), moving at `vel` (m/s).
    ///
    /// # Safety
    /// On the game's update thread.
    pub unsafe fn follow(&mut self, pos: DVec3, vel: DVec3) {
        let Some((p, v)) = focus_args(pos, vel) else {
            return;
        };
        // SAFETY: the game's function (caller's thread), two aligned points alive for the call.
        unsafe { (self.set)(&raw const p, &raw const v) };
        self.following = true;
    }

    /// The world streams around the player again (only if the mod had moved the focus).
    ///
    /// # Safety
    /// On the game's update thread.
    pub unsafe fn release(&mut self) {
        if std::mem::take(&mut self.following) {
            // SAFETY: the game's function, on its thread (caller).
            unsafe { (self.clear)() };
        }
    }

    /// The mod has the focus.
    #[must_use]
    pub fn following(&self) -> bool {
        self.following
    }

    /// The focus mode now (0 player, 1 entity, [`MODE_POSITION`]).
    ///
    /// # Safety
    /// `state` is readable (the game's global, or a test's).
    #[must_use]
    pub unsafe fn mode(&self) -> u32 {
        // SAFETY: caller's contract; an aligned `u32`.
        unsafe { (self.state as *const u32).read_volatile() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake focus global: mode, handle, position, velocity (as the game lays it out).
    #[repr(C, align(16))]
    struct State {
        mode: u32,
        handle: u32,
        _pad: [u32; 2],
        pos: [f32; 4],
        vel: [f32; 4],
    }

    static STATE: Mutex<State> = Mutex::new(State {
        mode: 0,
        handle: 0,
        _pad: [0; 2],
        pos: [0.0; 4],
        vel: [0.0; 4],
    });

    /// Mirrors the game's code: mode 2, then the two points.
    unsafe extern "system" fn set(p: *const Float4, v: *const Float4) {
        let mut s = STATE.lock().unwrap();
        s.mode = MODE_POSITION;
        // SAFETY: test, valid points.
        unsafe {
            s.pos = (*p).0;
            s.vel = (*v).0;
        }
    }

    unsafe extern "system" fn clear() {
        STATE.lock().unwrap().mode = 0;
    }

    fn focus() -> StreamFocus {
        let addr = &raw const STATE.lock().unwrap().mode as usize;
        StreamFocus {
            set,
            clear,
            state: addr,
            following: false,
        }
    }

    #[test]
    fn args_are_absolute_points_with_a_capped_velocity() {
        let (p, v) = focus_args(
            DVec3::new(-5340.5, 3460.25, 31.0),
            DVec3::new(10.0, 0.0, -2.0),
        )
        .unwrap();
        assert_eq!(p, Float4([-5340.5, 3460.25, 31.0, 0.0]));
        assert_eq!(v, Float4([10.0, 0.0, -2.0, 0.0]));
        let (_, fast) = focus_args(DVec3::ZERO, DVec3::new(0.0, 1000.0, 0.0)).unwrap();
        assert_eq!(fast, Float4([0.0, MAX_SPEED_M_S as f32, 0.0, 0.0]));
        let (_, unknown) = focus_args(DVec3::ZERO, DVec3::NAN).unwrap();
        assert_eq!(unknown, Float4([0.0; 4]));
        assert!(focus_args(DVec3::new(f64::NAN, 0.0, 0.0), DVec3::ZERO).is_none());
    }

    /// Followed during the flight, given back once at landing; a release without a follow
    /// leaves a focus the game set alone.
    #[test]
    fn follows_the_drone_then_gives_the_focus_back() {
        let mut f = focus();
        STATE.lock().unwrap().mode = 1;
        unsafe { f.release() };
        assert_eq!(STATE.lock().unwrap().mode, 1, "the game's focus kept");
        unsafe { f.follow(DVec3::new(100.0, -20.0, 45.0), DVec3::new(5.0, 0.0, 0.0)) };
        assert!(f.following());
        assert_eq!(unsafe { f.mode() }, MODE_POSITION);
        assert_eq!(STATE.lock().unwrap().pos, [100.0, -20.0, 45.0, 0.0]);
        assert_eq!(STATE.lock().unwrap().vel, [5.0, 0.0, 0.0, 0.0]);
        unsafe { f.follow(DVec3::NAN, DVec3::ZERO) };
        assert_eq!(
            STATE.lock().unwrap().pos,
            [100.0, -20.0, 45.0, 0.0],
            "NaN ignored"
        );
        unsafe { f.release() };
        assert_eq!(unsafe { f.mode() }, 0);
        assert!(!f.following());
    }

    /// Another game build: nothing is called.
    #[test]
    fn other_code_is_refused() {
        let mem = vec![0u8; 0x0c00_0000];
        let image = TitleImage {
            base: mem.as_ptr() as usize,
            size: mem.len(),
        };
        assert!(unsafe { StreamFocus::find(&image) }.is_none());
    }
}
