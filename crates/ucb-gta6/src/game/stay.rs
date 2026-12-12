// SPDX-License-Identifier: GPL-3.0-or-later
//! The character stays where they stood during a flight: the world streams around the drone
//! through the game's focus (`stream_focus.rs`), so nothing near the drone (mission markers,
//! cutscenes, water, new areas) ever reaches the character. Their place is saved at takeoff;
//! if they move more than [`STAY_RADIUS_M`] (pushed, falling) they are put back, and at the end
//! of the flight (or on a mod panic) they get their place back if they moved.
//!
//! The game may move them itself: a respawn after a death, a save loaded, a mission. Farther
//! than [`MOVED_BY_THE_GAME_M`] from home, or another character, is the game's doing: they are
//! left where it put them (the flight then ends). During a load there is no character: nothing
//! is touched.
//!
//! The game's own "set position" moves them when it is known (`game_move.rs`), else a raw
//! write of their saved position bytes.

use glam::DVec3;

use crate::game::player::PlayerPose;

/// The character is put back once they are this far (m) from their takeoff place,
/// horizontally or vertically.
pub const STAY_RADIUS_M: f64 = 2.0;
/// At the end of the flight they are given their place back only if they moved more than
/// this (m): a character standing still is not touched.
pub const RESTORE_M: f64 = 0.5;
/// Farther than this (m) from home, the game moved them itself (no push or fall goes that far
/// in a frame while the mod puts them back from 2 m).
pub const MOVED_BY_THE_GAME_M: f64 = 50.0;
/// `CPed`: position (three `f32`, local to the cell) then the 32 m cell
/// (two `i16`); the 4th row of the frame (`PED_MATRIX + 0x30`).
pub const PED_POSITION: usize = 0x70;

/// The 16 position bytes for this absolute point, in the cell of `saved` (the cell is not
/// rewritten: the game moves a character to another cell through its own bookkeeping).
#[must_use]
pub fn position_bytes(saved: [u8; 16], absolute: DVec3) -> [u8; 16] {
    let cell = |o: usize| i16::from_le_bytes([saved[o], saved[o + 1]]);
    let local = absolute - crate::game::camera::cell_offset((cell(12), cell(14)));
    let mut out = saved;
    for (k, v) in [local.x, local.y, local.z].into_iter().enumerate() {
        out[4 * k..4 * k + 4].copy_from_slice(&(v as f32).to_le_bytes());
    }
    out
}

/// The absolute point of 16 position bytes (inverse of [`position_bytes`]).
#[must_use]
pub fn absolute_of(bytes: [u8; 16]) -> DVec3 {
    let f = |k: usize| {
        f64::from(f32::from_le_bytes(
            bytes[4 * k..4 * k + 4].try_into().expect("4 bytes"),
        ))
    };
    let cell = |o: usize| i16::from_le_bytes([bytes[o], bytes[o + 1]]);
    crate::game::camera::cell_offset((cell(12), cell(14))) + DVec3::new(f(0), f(1), f(2))
}

/// Farther than `radius` (m) horizontally or vertically.
#[must_use]
pub fn beyond(moved: DVec3, radius: f64) -> bool {
    moved.truncate().length() > radius || moved.z.abs() > radius
}

/// The character pointed to by the global, if there is one.
///
/// # Safety
/// `slot` is the game's local-character global (or a readable equivalent).
unsafe fn ped(slot: *const usize) -> Option<usize> {
    // SAFETY: readable global, 8-aligned (caller's contract).
    let ped = unsafe { slot.read_volatile() };
    (ped >= 0x1_0000 && ped.is_multiple_of(8)).then_some(ped)
}

/// What a flying frame found of the character.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Watch {
    /// Home, or put back home: how far (m) they had gone.
    Home(DVec3),
    /// Far from home in one go: the game placed them (respawn, save loaded, mission).
    MovedByTheGame(DVec3),
    /// Another character in the global (a save loaded, a character switch).
    Replaced,
    /// No character (a load in progress).
    Absent,
}

/// The character kept home during a flight.
#[derive(Clone, Copy, Debug)]
pub struct Stay {
    ped: usize,
    saved: [u8; 16],
    /// Their pose at takeoff.
    pub takeoff: PlayerPose,
    /// The game's own move, when it is used (otherwise a raw write of the position).
    game_move: Option<crate::game::game_move::GameMove>,
    /// How many times they were put back during this flight.
    put_backs: u32,
}

impl Stay {
    /// Saves the character's place; `None` if there is none.
    ///
    /// # Safety
    /// On the game's update thread; `slot` is the local-character global,
    /// which points to a live `CPed` or is zero.
    #[must_use]
    pub unsafe fn start(slot: *const usize, takeoff: PlayerPose) -> Option<Stay> {
        // SAFETY: caller's contract.
        let ped = unsafe { ped(slot) }?;
        // SAFETY: live `CPed` (bytes: no alignment required).
        let saved = unsafe { ((ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
        Some(Stay {
            ped,
            saved,
            takeoff,
            game_move: None,
            put_backs: 0,
        })
    }

    /// Moves them through the game's own code from now on (`None`: raw writes).
    pub fn use_game_move(&mut self, game_move: Option<crate::game::game_move::GameMove>) {
        self.game_move = game_move;
    }

    /// They are moved through the game's own code.
    #[must_use]
    pub fn moves_through_the_game(&self) -> bool {
        self.game_move.is_some()
    }

    /// The character kept.
    #[must_use]
    pub fn ped(&self) -> usize {
        self.ped
    }

    /// Where they were at takeoff (absolute).
    #[must_use]
    pub fn home(&self) -> DVec3 {
        absolute_of(self.saved)
    }

    /// Times they were put back during this flight.
    #[must_use]
    pub fn put_backs(&self) -> u32 {
        self.put_backs
    }

    /// Puts them at their saved place.
    ///
    /// # Safety
    /// On the game's update thread; `self.ped` is live.
    unsafe fn put_home(&self) {
        match self.game_move {
            // SAFETY: caller's contract; the move was found for this character.
            Some(m) => unsafe { m.place(self.ped, absolute_of(self.saved)) },
            // SAFETY: the same live `CPed`, written from the game thread.
            None => unsafe {
                ((self.ped + PED_POSITION) as *mut [u8; 16]).write_volatile(self.saved);
            },
        }
    }

    /// Where the character is, from their takeoff place.
    ///
    /// # Safety
    /// As [`Stay::start`].
    pub unsafe fn watch(&self, slot: *const usize) -> Watch {
        // SAFETY: caller's contract.
        match unsafe { ped(slot) } {
            None => Watch::Absent,
            Some(p) if p != self.ped => Watch::Replaced,
            Some(_) => {
                // SAFETY: the same live `CPed`.
                let now = unsafe { ((self.ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
                let moved = absolute_of(now) - absolute_of(self.saved);
                if beyond(moved, MOVED_BY_THE_GAME_M) {
                    Watch::MovedByTheGame(moved)
                } else {
                    Watch::Home(moved)
                }
            }
        }
    }

    /// Every flying frame: puts them back if they went beyond [`STAY_RADIUS_M`] (not if the
    /// game moved them itself).
    ///
    /// # Safety
    /// As [`Stay::start`].
    pub unsafe fn keep(&mut self, slot: *const usize) -> Watch {
        // SAFETY: caller's contract.
        let watch = unsafe { self.watch(slot) };
        let Watch::Home(moved) = watch else {
            return watch;
        };
        if beyond(moved, STAY_RADIUS_M) {
            // SAFETY: `moved` checked it is the same live character.
            unsafe { self.put_home() };
            self.put_backs += 1;
            if self.put_backs <= 5 || self.put_backs.is_power_of_two() {
                tracing::warn!(
                    target: "focus",
                    moved = ?moved,
                    put_backs = self.put_backs,
                    "the character moved during the flight: put back"
                );
            }
        }
        watch
    }

    /// Gives them their place back if they moved, if it is still the same character and the
    /// game did not place them itself.
    ///
    /// # Safety
    /// As [`Stay::start`].
    pub unsafe fn restore(&self, slot: *const usize) {
        // SAFETY: caller's contract.
        if let Watch::Home(moved) = unsafe { self.watch(slot) }
            && beyond(moved, RESTORE_M)
        {
            // SAFETY: the same live `CPed`, on the game thread.
            unsafe { self.put_home() };
            tracing::info!(moved = ?moved, "character given their takeoff place back");
        }
    }
}

/// At the end of a flight (or after a mod panic): the character gets their takeoff place back
/// if they are there and moved. During a load nothing is done: the game places them, and the
/// mod never comes back to it (a new character may take the same address).
///
/// # Safety
/// On the game thread; `slot` is the address of the local-character global.
pub unsafe fn give_back(stay: Stay, slot: usize) {
    let slot = slot as *const usize;
    // SAFETY: caller's contract.
    match unsafe { stay.watch(slot) } {
        // SAFETY: caller's contract.
        Watch::Home(_) => unsafe { stay.restore(slot) },
        Watch::Absent => {
            tracing::info!("flight ended during a load: the game places the character")
        }
        w => tracing::info!(?w, "the game placed the character: left there"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(16))]
    struct FakePed([u8; 0x100]);

    fn position(ped: &FakePed) -> [u8; 16] {
        ped.0[PED_POSITION..PED_POSITION + 16].try_into().unwrap()
    }

    fn put(ped: &mut FakePed, absolute: DVec3) {
        let bytes = position_bytes(position(ped), absolute);
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&bytes);
    }

    fn pose() -> PlayerPose {
        PlayerPose {
            feet: DVec3::new(1.0, 2.0, 2.0),
            heading_rad: 0.0,
            cell: (-167, 108),
        }
    }

    const HOME: DVec3 = DVec3::new(-5340.0, 3460.0, 30.0);

    fn at_home() -> Box<FakePed> {
        let mut ped = Box::new(FakePed([0u8; 0x100]));
        let bytes = position_bytes([0u8; 16], HOME);
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&bytes);
        ped
    }

    #[test]
    fn position_bytes_read_back() {
        let p = DVec3::new(-5194.25, 3576.5, 44.0);
        let back = absolute_of(position_bytes([0u8; 16], p));
        assert!((back - p).length() < 1e-3, "{back}");
    }

    /// The bytes keep the saved cell (the position within it grows).
    #[test]
    fn position_bytes_keep_the_cell() {
        let mut saved = [0u8; 16];
        saved[12..14].copy_from_slice(&(-167i16).to_le_bytes());
        saved[14..16].copy_from_slice(&108i16.to_le_bytes());
        let out = position_bytes(
            saved,
            DVec3::new(-167.0 * 32.0 + 150.0, 108.0 * 32.0 + 20.0, 44.0),
        );
        let f = |k: usize| f32::from_le_bytes(out[4 * k..4 * k + 4].try_into().unwrap());
        assert_eq!((f(0), f(1), f(2)), (150.0, 20.0, 44.0));
        assert_eq!(out[12..16], saved[12..16]);
    }

    /// A character who shifts a little is left alone; pushed away or falling, they are put
    /// back where they stood.
    #[test]
    fn stays_home_during_the_flight() {
        let mut ped = at_home();
        let before = position(&ped);
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let mut stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        assert!((stay.home() - HOME).length() < 1e-3);
        assert_eq!(unsafe { stay.keep(&slot) }, Watch::Home(DVec3::ZERO));
        put(&mut ped, HOME + DVec3::new(1.0, 1.0, 0.0));
        unsafe { stay.keep(&slot) };
        assert_ne!(position(&ped), before, "a small shift is not corrected");
        assert_eq!(stay.put_backs(), 0);
        put(&mut ped, HOME + DVec3::new(3.0, 0.0, 0.0));
        let Watch::Home(moved) = (unsafe { stay.keep(&slot) }) else {
            panic!("pushed: still home")
        };
        assert!((moved - DVec3::new(3.0, 0.0, 0.0)).length() < 1e-3);
        assert_eq!(position(&ped), before, "pushed: put back");
        put(&mut ped, HOME - DVec3::new(0.0, 0.0, 2.5));
        unsafe { stay.keep(&slot) };
        assert_eq!(position(&ped), before, "falling: put back");
        assert_eq!(stay.put_backs(), 2);
    }

    /// With the game's own move, they are put back through it (world grid and physics follow).
    #[test]
    fn put_back_through_the_game() {
        use crate::game::game_move::tests::CALLS;
        let mut ped = at_home();
        let at = std::ptr::from_ref(&*ped) as usize;
        let slot: usize = at;
        let mut stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        stay.use_game_move(Some(crate::game::game_move::GameMove::recording()));
        assert!(stay.moves_through_the_game());
        put(&mut ped, HOME + DVec3::new(0.0, 10.0, 0.0));
        unsafe { stay.keep(&slot) };
        assert!(CALLS.lock().unwrap().contains(&(
            at,
            [-5340.0, 3460.0, 30.0, 0.0],
            true,
            true,
            true
        )));
    }

    /// At the end of the flight: put back only if they moved; another character (reloaded save)
    /// is never touched; no character (loading): nothing kept.
    #[test]
    fn restore_only_a_moved_character() {
        let mut ped = at_home();
        let before = position(&ped);
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        put(&mut ped, HOME + DVec3::new(0.2, 0.0, 0.0));
        let shifted = position(&ped);
        unsafe { stay.restore(&slot) };
        assert_eq!(position(&ped), shifted, "standing still: not touched");
        put(&mut ped, HOME + DVec3::new(1.0, 0.0, 0.0));
        unsafe { stay.restore(&slot) };
        assert_eq!(position(&ped), before);

        let other = Box::new(FakePed([0u8; 0x100]));
        let elsewhere: usize = std::ptr::from_ref(&*other) as usize;
        let mut stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        assert_eq!(unsafe { stay.keep(&elsewhere) }, Watch::Replaced);
        unsafe { stay.restore(&elsewhere) };
        assert_eq!(other.0, [0u8; 0x100]);
        assert!(unsafe { Stay::start(&0usize, pose()) }.is_none());
    }

    /// The game moves the character itself (respawn after a death, a save loaded, a mission):
    /// far from home in one go, they are left where the game put them, during the flight and
    /// at its end.
    #[test]
    fn the_game_may_move_the_character() {
        let mut ped = at_home();
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let mut stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        let hospital = HOME + DVec3::new(400.0, -250.0, 5.0);
        put(&mut ped, hospital);
        let placed = position(&ped);
        assert!(matches!(
            unsafe { stay.keep(&slot) },
            Watch::MovedByTheGame(_)
        ));
        assert_eq!(position(&ped), placed, "not put back");
        assert_eq!(stay.put_backs(), 0);
        unsafe { stay.restore(&slot) };
        assert_eq!(position(&ped), placed, "not given the takeoff place back");
    }

    /// During a load there is no character: nothing is touched.
    #[test]
    fn no_character_during_a_load() {
        let ped = at_home();
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let mut stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        assert_eq!(unsafe { stay.keep(&0usize) }, Watch::Absent);
        assert_eq!(stay.put_backs(), 0);
    }

    /// The flight ends while the character is away (a load): the game places them, the mod
    /// does not come back to it later (a new character may take the same address).
    #[test]
    fn give_back_only_a_character_there() {
        let mut ped = at_home();
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let stay = unsafe { Stay::start(&slot, pose()) }.unwrap();
        put(&mut ped, HOME + DVec3::new(10.0, 0.0, 0.0));
        let away = position(&ped);
        unsafe { give_back(stay, std::ptr::from_ref(&0usize) as usize) };
        assert_eq!(position(&ped), away);
        unsafe { give_back(stay, std::ptr::from_ref(&slot) as usize) };
        assert!(
            (absolute_of(position(&ped)) - HOME).length() < 1e-3,
            "there: given back"
        );
    }
}
