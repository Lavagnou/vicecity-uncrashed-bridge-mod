// SPDX-License-Identifier: GPL-3.0-or-later
//! Moving the hidden character with the game's own code (`docs/re-notes.md` § 8).
//!
//! A raw write of the character's position (`CPed + 0x70`) leaves the rest of the game
//! behind: the physics object (`[ped + 0x38]`) stays at the takeoff and the game copies it
//! back into the character every frame, the absolute-position cache (`[ped + 0xf0]`) stays
//! there too, and the character cannot change cell. The game's entity "set position"
//! virtual does all of it: it splits the absolute point into cell and position within it,
//! updates the world grid, then the physics object (teleported), then notifies the systems
//! that follow the entity.
//!
//! The virtual is found in the character's own table at run time, and used only when that
//! table is the one read in the image: "get absolute position" at
//! [`GET_ABSOLUTE_POSITION_SLOT`] and one of the known "set position" at
//! [`SET_POSITION_SLOT`]. Otherwise the mod keeps the raw write.

use glam::DVec3;

use crate::game::addresses::{GET_ABSOLUTE_POSITION, SET_POSITION};
use crate::image::TitleImage;

/// Index of "get absolute position" in an entity's virtual table.
pub const GET_ABSOLUTE_POSITION_SLOT: usize = 39;
/// Index of "set position (absolute point, update world, update physics, warp)".
pub const SET_POSITION_SLOT: usize = GET_ABSOLUTE_POSITION_SLOT + 8;
/// Pulled back further than this (m) between two frames: the game did not keep the move.
pub const PULL_BACK_M: f64 = 30.0;
/// Pull-backs in a row that end the moves beyond the hold radius for the flight.
pub const PULL_BACKS_TO_STOP: u32 = 3;

/// An absolute point as the game passes it: `x, y, z` then a 4th word the game overwrites
/// with the cell.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point(pub [f32; 4]);

/// The game's entity "set position": the entity, the absolute point, update the world grid,
/// update the physics object, warp (no interpolation from the old place).
pub type SetPosition = unsafe extern "system" fn(*mut u8, *const Point, bool, bool, bool);

/// "Set position" of the entity whose virtual table starts with `entries`, if that table is
/// the one read in the image.
#[must_use]
pub fn set_position_in(entries: &[usize], image: &TitleImage) -> Option<usize> {
    let get = *entries.get(GET_ABSOLUTE_POSITION_SLOT)?;
    let set = *entries.get(SET_POSITION_SLOT)?;
    (get == image.va(GET_ABSOLUTE_POSITION) && SET_POSITION.iter().any(|&va| image.va(va) == set))
        .then_some(set)
}

/// The game's own move, for one character.
#[derive(Clone, Copy, Debug)]
pub struct GameMove {
    set_position: SetPosition,
}

impl GameMove {
    /// The move of the character at `ped`, if its table is the expected one.
    ///
    /// # Safety
    /// `ped` is a live `CPed` (its first word is its virtual table).
    #[must_use]
    pub unsafe fn of(ped: usize, image: &TitleImage) -> Option<GameMove> {
        if ped < 0x1_0000 || !ped.is_multiple_of(8) {
            return None;
        }
        // SAFETY: live `CPed` (caller's contract): its first word is its table.
        let table = unsafe { (ped as *const usize).read_volatile() };
        let inside = |a: usize| (image.base..image.base + image.size).contains(&a);
        if !inside(table) || !table.is_multiple_of(8) {
            return None;
        }
        let entries: Vec<usize> = (0..=SET_POSITION_SLOT)
            // SAFETY: the table lies in the image, read-only data mapped with it.
            .map(|i| unsafe { (table as *const usize).add(i).read_volatile() })
            .collect();
        let set = set_position_in(&entries, image)?;
        // SAFETY: the address of one of the game's "set position" functions, checked above.
        let set_position = unsafe { std::mem::transmute::<usize, SetPosition>(set) };
        Some(GameMove { set_position })
    }

    /// Moves the character at `ped` to this absolute point, world and physics included.
    ///
    /// # Safety
    /// On the game's update thread; `ped` is the live `CPed` this move was found for.
    pub unsafe fn place(&self, ped: usize, absolute: DVec3) {
        if !absolute.is_finite() {
            return;
        }
        let point = Point([absolute.x as f32, absolute.y as f32, absolute.z as f32, 0.0]);
        // SAFETY: the game's own function on its own entity, on its update thread (caller).
        unsafe { (self.set_position)(ped as *mut u8, &raw const point, true, true, true) };
    }
}

/// Watches the moves beyond the hold radius: after [`PULL_BACKS_TO_STOP`] pull-backs in a
/// row the game is not keeping them, and the character is held within the radius again for
/// the rest of the flight (the back-and-forth preceded the hangs, `docs/re-notes.md` § 8).
#[derive(Clone, Copy, Debug, Default)]
pub struct MoveGuard {
    pulled_in_a_row: u32,
    stopped: bool,
}

impl MoveGuard {
    /// The drift seen this frame (m, horizontal); `true` when this frame stopped the moves.
    pub fn frame(&mut self, drift_xy: Option<f64>) -> bool {
        if self.stopped {
            return false;
        }
        match drift_xy {
            Some(d) if d > PULL_BACK_M => self.pulled_in_a_row += 1,
            Some(_) => self.pulled_in_a_row = 0,
            None => {}
        }
        self.stopped = self.pulled_in_a_row >= PULL_BACKS_TO_STOP;
        self.stopped
    }

    /// Moves beyond the hold radius still allowed.
    #[must_use]
    pub fn lifts_the_radius(&self) -> bool {
        !self.stopped
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The calls a [`recording`] "set position" received: entity, point, the three flags.
    /// One call: entity, point, update world, update physics, warp.
    pub(crate) type Call = (usize, [f32; 4], bool, bool, bool);

    pub(crate) static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

    /// A "set position" that records its call and writes the point as the game would.
    pub(crate) unsafe extern "system" fn recording(
        ped: *mut u8,
        point: *const Point,
        world: bool,
        physics: bool,
        warp: bool,
    ) {
        // SAFETY: test fixture, valid point.
        let p = unsafe { *point };
        CALLS
            .lock()
            .unwrap()
            .push((ped as usize, p.0, world, physics, warp));
        let bytes = crate::game::carry::hidden_bytes(
            [0u8; 16],
            DVec3::new(f64::from(p.0[0]), f64::from(p.0[1]), f64::from(p.0[2])),
        );
        // SAFETY: test fixture: a fake character of at least 0x80 bytes.
        unsafe {
            ped.add(crate::game::carry::PED_POSITION)
                .cast::<[u8; 16]>()
                .write_unaligned(bytes);
        }
    }

    impl GameMove {
        pub(crate) fn recording() -> GameMove {
            GameMove {
                set_position: recording,
            }
        }
    }

    const BASE: usize = 0x7ff6_0000_0000;

    fn image() -> TitleImage {
        TitleImage {
            base: BASE,
            size: 0x0c00_0000,
        }
    }

    fn table() -> Vec<usize> {
        let img = image();
        let mut t = vec![BASE + 0x1000; SET_POSITION_SLOT + 4];
        t[GET_ABSOLUTE_POSITION_SLOT] = img.va(GET_ABSOLUTE_POSITION);
        t[SET_POSITION_SLOT] = img.va(SET_POSITION[0]);
        t
    }

    #[test]
    fn set_position_found_in_the_expected_table() {
        let t = table();
        assert_eq!(set_position_in(&t, &image()), Some(t[SET_POSITION_SLOT]));
        let mut base_class = table();
        base_class[SET_POSITION_SLOT] = image().va(SET_POSITION[1]);
        assert_eq!(
            set_position_in(&base_class, &image()),
            Some(base_class[SET_POSITION_SLOT])
        );
    }

    /// Another layout (an update of the game): nothing is called.
    #[test]
    fn another_table_is_refused() {
        let mut moved = table();
        moved[GET_ABSOLUTE_POSITION_SLOT] = BASE + 0x2000;
        assert_eq!(set_position_in(&moved, &image()), None);
        let mut other = table();
        other[SET_POSITION_SLOT] = BASE + 0x3000;
        assert_eq!(set_position_in(&other, &image()), None);
        assert_eq!(
            set_position_in(&table()[..SET_POSITION_SLOT], &image()),
            None
        );
    }

    /// The table is read through the character; one outside the image is never read.
    #[test]
    fn found_through_the_characters_table() {
        // an image spanning the whole address space, so that the test table lies in it
        let wide = TitleImage {
            base: 0x1_0000,
            size: 0x7fff_0000_0000,
        };
        let mut t = vec![wide.base; SET_POSITION_SLOT + 4];
        t[GET_ABSOLUTE_POSITION_SLOT] = wide.va(GET_ABSOLUTE_POSITION);
        t[SET_POSITION_SLOT] = wide.va(SET_POSITION[0]);
        let ped: Box<[usize; 32]> = Box::new([t.as_ptr() as usize; 32]);
        assert!(unsafe { GameMove::of(ped.as_ptr() as usize, &wide) }.is_some());
        assert!(
            unsafe { GameMove::of(ped.as_ptr() as usize, &image()) }.is_none(),
            "table outside the image"
        );
        let none: Box<[usize; 32]> = Box::new([0; 32]);
        assert!(unsafe { GameMove::of(none.as_ptr() as usize, &wide) }.is_none());
    }

    #[test]
    fn place_warps_world_and_physics_to_the_absolute_point() {
        let mut ped = Box::new([0u8; 0x100]);
        let at = ped.as_mut_ptr() as usize;
        unsafe { GameMove::recording().place(at, DVec3::new(-5194.5, 3576.25, 44.0)) };
        let calls = CALLS.lock().unwrap();
        assert!(
            calls.contains(&(at, [-5194.5, 3576.25, 44.0, 0.0], true, true, true)),
            "{calls:?}"
        );
    }

    #[test]
    fn pull_backs_in_a_row_stop_the_moves() {
        let mut g = MoveGuard::default();
        assert!(g.lifts_the_radius());
        assert!(!g.frame(Some(40.0)));
        assert!(!g.frame(Some(0.5)), "one pull-back alone");
        assert!(!g.frame(None));
        assert!(!g.frame(Some(40.0)));
        assert!(!g.frame(Some(40.0)));
        assert!(g.frame(Some(40.0)), "the third in a row");
        assert!(!g.lifts_the_radius());
        assert!(!g.frame(Some(40.0)), "stopped once");
    }
}
