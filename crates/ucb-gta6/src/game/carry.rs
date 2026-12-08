// SPDX-License-Identifier: GPL-3.0-or-later
//! The character follows the drone during the flight, hidden under the
//! ground: the game only loads the map and physics (cars, objects,
//! interiors) around them (`docs/re-notes.md` § 14). Their place is saved at
//! takeoff and given back at the end of the flight (or on a mod panic).
//!
//! Writing their position (`CPed + 0x70`) really moves them; held under the
//! ground, they stay there (in-game tests at 3 to 40 m deep).

use glam::DVec3;

use crate::game::player::PlayerPose;

/// Depth (m) of the hiding place below the lowest ground under the drone: out of the game's
/// trigger zones (missions, cutscenes, pickups, prompts: a few metres high around a marker on
/// the ground). 6 m until 2026-12-08; 40 m was held in game.
pub const HIDE_DEPTH_M: f64 = 40.0;
/// `CPed`: position (three `f32`, local to the cell) then the 32 m cell
/// (two `i16`); the 4th row of the frame (`PED_MATRIX + 0x30`).
pub const PED_POSITION: usize = 0x70;

/// The 16 position bytes for this absolute point, in the saved (takeoff) cell. The cell is
/// not rewritten: the game moves a character to another cell through its own bookkeeping,
/// which a raw write skips (the camera, a plain value, is written in its own cell).
#[must_use]
pub fn hidden_bytes(saved: [u8; 16], absolute: DVec3) -> [u8; 16] {
    let cell = |o: usize| i16::from_le_bytes([saved[o], saved[o + 1]]);
    let local = absolute - crate::game::camera::cell_offset((cell(12), cell(14)));
    let mut out = saved;
    for (k, v) in [local.x, local.y, local.z].into_iter().enumerate() {
        out[4 * k..4 * k + 4].copy_from_slice(&(v as f32).to_le_bytes());
    }
    out
}

/// The absolute point of 16 position bytes (inverse of [`hidden_bytes`]).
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

/// The character carried during a flight.
#[derive(Clone, Copy, Debug)]
pub struct Carry {
    ped: usize,
    saved: [u8; 16],
    /// The last hiding place written.
    hidden: Option<[u8; 16]>,
    /// Their pose at takeoff (where they will be given back).
    pub takeoff: PlayerPose,
    /// The game's own move, when it is used (otherwise a raw write of the position).
    game_move: Option<crate::game::game_move::GameMove>,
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

impl Carry {
    /// Saves the character's place; `None` if there is none.
    ///
    /// # Safety
    /// On the game's update thread; `slot` is the local-character global,
    /// which points to a live `CPed` or is zero.
    #[must_use]
    pub unsafe fn start(slot: *const usize, takeoff: PlayerPose) -> Option<Carry> {
        // SAFETY: caller's contract.
        let ped = unsafe { ped(slot) }?;
        // SAFETY: live `CPed` (bytes: no alignment required).
        let saved = unsafe { ((ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
        Some(Carry {
            ped,
            saved,
            hidden: None,
            takeoff,
            game_move: None,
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

    /// Puts them at these position bytes (raw) or at their absolute point (game move).
    ///
    /// # Safety
    /// On the game's update thread; `self.ped` is live.
    unsafe fn put(&self, bytes: [u8; 16]) {
        match self.game_move {
            // SAFETY: caller's contract; the move was found for this character.
            Some(m) => unsafe { m.place(self.ped, absolute_of(bytes)) },
            // SAFETY: the same live `CPed`, written from the game thread.
            None => unsafe { ((self.ped + PED_POSITION) as *mut [u8; 16]).write_volatile(bytes) },
        }
    }

    /// The character carried.
    #[must_use]
    pub fn ped(&self) -> usize {
        self.ped
    }

    /// Places them at this absolute point, if it is still the same character.
    ///
    /// # Safety
    /// As [`Carry::start`].
    pub unsafe fn hold(&mut self, slot: *const usize, absolute: DVec3) {
        if !absolute.is_finite() {
            return;
        }
        // SAFETY: caller's contract.
        if unsafe { ped(slot) } == Some(self.ped) {
            if let Some(m) = self.game_move {
                // SAFETY: the same live `CPed`, on the game thread; the game picks the cell.
                unsafe { m.place(self.ped, absolute) };
                // SAFETY: the same live `CPed`.
                let written =
                    unsafe { ((self.ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
                self.hidden = Some(written);
            } else {
                let hidden = hidden_bytes(self.saved, absolute);
                // SAFETY: the same live `CPed`, written from the game thread.
                unsafe { ((self.ped + PED_POSITION) as *mut [u8; 16]).write_volatile(hidden) };
                self.hidden = Some(hidden);
            }
        }
    }

    /// How the game moved them (m) from the last hiding place written; `None` before the
    /// first one or if it is another character.
    ///
    /// # Safety
    /// As [`Carry::start`].
    pub unsafe fn drift(&self, slot: *const usize) -> Option<DVec3> {
        let hidden = self.hidden?;
        // SAFETY: caller's contract.
        if unsafe { ped(slot) } != Some(self.ped) {
            return None;
        }
        // SAFETY: the same live `CPed`.
        let now = unsafe { ((self.ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
        Some(absolute_of(now) - absolute_of(hidden))
    }

    /// After the give-back, on the following frames: if the game overwrote
    /// the hiding place on top of it (update on another thread at the same
    /// time), puts it back; `true` if that happened. A character that moved
    /// elsewhere is not touched.
    ///
    /// # Safety
    /// As [`Carry::start`].
    pub unsafe fn check_returned(&self, slot: *const usize) -> bool {
        // SAFETY: caller's contract.
        if self.hidden.is_none() || unsafe { ped(slot) } != Some(self.ped) {
            return false;
        }
        // SAFETY: the same live `CPed`.
        let now = unsafe { ((self.ped + PED_POSITION) as *const [u8; 16]).read_volatile() };
        if Some(now) != self.hidden {
            return false;
        }
        // SAFETY: the same live `CPed`, on the game thread.
        unsafe { self.put(self.saved) };
        true
    }

    /// Gives them their place back, if it is still the same character.
    ///
    /// # Safety
    /// As [`Carry::start`].
    pub unsafe fn restore(&self, slot: *const usize) {
        // SAFETY: caller's contract.
        if unsafe { ped(slot) } == Some(self.ped) {
            // SAFETY: the same live `CPed`, on the game thread.
            unsafe { self.put(self.saved) };
        }
    }
}

/// Frames during which the character's give-back is verified.
pub const RETURN_CHECK_FRAMES: u32 = 60;

/// The character to give back after a flight, tracked frame by frame: given
/// back as soon as they are there (not during a load), then verified for a
/// few frames.
#[derive(Debug)]
pub struct GiveBack {
    carry: Carry,
    /// Address of the local-character global.
    slot: usize,
    restored: bool,
    checks_left: u32,
}

impl GiveBack {
    #[must_use]
    pub fn new(carry: Carry, slot: usize) -> GiveBack {
        GiveBack {
            carry,
            slot,
            restored: false,
            checks_left: RETURN_CHECK_FRAMES,
        }
    }

    /// One frame; `true` when finished (given back and verified, or another character).
    ///
    /// # Safety
    /// On the game thread; `slot` is the local-character global.
    pub unsafe fn step(&mut self) -> bool {
        let slot = self.slot as *const usize;
        if !self.restored {
            // SAFETY: caller's contract.
            return match unsafe { ped(slot) } {
                None => false,
                Some(p) if p != self.carry.ped => {
                    tracing::warn!("another character came back: the old one is not given back");
                    true
                }
                Some(_) => {
                    // SAFETY: the same live `CPed`.
                    unsafe { self.carry.restore(slot) };
                    self.restored = true;
                    false
                }
            };
        }
        // SAFETY: caller's contract.
        if unsafe { self.carry.check_returned(slot) } {
            tracing::warn!(
                "character put back in place a second time (the game had overwritten it)"
            );
        }
        self.checks_left = self.checks_left.saturating_sub(1);
        self.checks_left == 0
    }
}

/// The give-back in progress, served by the frame hook even if the mod is disabled.
static GIVING_BACK: std::sync::Mutex<Option<GiveBack>> = std::sync::Mutex::new(None);

/// Gives the character back (right away if they are there, otherwise as
/// soon as they return).
///
/// # Safety
/// As [`GiveBack::step`].
pub unsafe fn give_back(carry: Carry, slot: usize) {
    let mut g = GiveBack::new(carry, slot);
    // SAFETY: caller's contract.
    let done = unsafe { g.step() };
    *GIVING_BACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = (!done).then_some(g);
}

/// One frame of the give-back in progress (frame hook; never waits).
///
/// # Safety
/// On the game thread.
pub unsafe fn service() {
    let Ok(mut g) = GIVING_BACK.try_lock() else {
        return;
    };
    // SAFETY: caller's contract; `slot` recorded by `give_back`.
    if let Some(current) = g.as_mut()
        && unsafe { current.step() }
    {
        *g = None;
    }
}

/// A new flight begins: a verification in progress stops (the character
/// is there, so already given back).
pub fn forget_checks() {
    let mut g = GIVING_BACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.as_ref().is_some_and(|g| g.restored) {
        *g = None;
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

    fn pose() -> PlayerPose {
        PlayerPose {
            feet: DVec3::new(1.0, 2.0, 2.0),
            heading_rad: 0.0,
            cell: (-167, 108),
        }
    }

    #[test]
    fn position_bytes_read_back() {
        let p = DVec3::new(-5194.25, 3576.5, 44.0);
        let back = absolute_of(hidden_bytes([0u8; 16], p));
        assert!((back - p).length() < 1e-3, "{back}");
    }

    /// Where the game put the character since the last hold, seen before the next one.
    #[test]
    fn drift_from_the_hiding_place() {
        let mut ped = Box::new(FakePed([0u8; 0x100]));
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let mut carry = unsafe { Carry::start(&slot, pose()) }.unwrap();
        assert_eq!(unsafe { carry.drift(&slot) }, None, "nothing held yet");
        unsafe { carry.hold(&slot, DVec3::new(-5194.0, 3576.0, 44.0)) };
        assert_eq!(unsafe { carry.drift(&slot) }, Some(DVec3::ZERO));
        // the game moves them 120 m away (and to another cell)
        let moved = hidden_bytes(position(&ped), DVec3::new(-5314.0, 3576.0, 44.0));
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&moved);
        let d = unsafe { carry.drift(&slot) }.unwrap();
        assert!((d - DVec3::new(-120.0, 0.0, 0.0)).length() < 1e-3, "{d}");
    }

    /// The hiding place keeps the takeoff cell saved (the position within it grows): the
    /// game changes a character's cell through its own bookkeeping, which a raw write skips
    /// (two hangs far from the takeoff once the cell was rewritten, 2026-12-08).
    #[test]
    fn hidden_position_keeps_the_cell() {
        let mut saved = [0u8; 16];
        saved[0..4].copy_from_slice(&1f32.to_le_bytes());
        saved[12..14].copy_from_slice(&(-167i16).to_le_bytes());
        saved[14..16].copy_from_slice(&108i16.to_le_bytes());
        let out = hidden_bytes(
            saved,
            DVec3::new(-167.0 * 32.0 + 150.0, 108.0 * 32.0 + 20.0, 44.0),
        );
        let f = |k: usize| f32::from_le_bytes(out[4 * k..4 * k + 4].try_into().unwrap());
        assert_eq!((f(0), f(1), f(2)), (150.0, 20.0, 44.0));
        assert_eq!(out[12..16], saved[12..16]);
    }

    /// With the game's own move, the character is held and given back through it (world
    /// grid and physics follow); the hiding place is what the game wrote.
    #[test]
    fn game_move_carries_and_gives_back() {
        use crate::game::game_move::tests::CALLS;
        let mut ped = Box::new(FakePed([0u8; 0x100]));
        let takeoff = hidden_bytes([0u8; 16], DVec3::new(-5340.0, 3460.0, 30.0));
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&takeoff);
        let at = std::ptr::from_ref(&*ped) as usize;
        let slot: usize = at;
        let mut carry = unsafe { Carry::start(&slot, pose()) }.unwrap();
        carry.use_game_move(Some(crate::game::game_move::GameMove::recording()));
        assert!(carry.moves_through_the_game());
        unsafe { carry.hold(&slot, DVec3::new(-5000.0, 3500.0, 20.0)) };
        assert!(CALLS.lock().unwrap().contains(&(
            at,
            [-5000.0, 3500.0, 20.0, 0.0],
            true,
            true,
            true
        )));
        assert_eq!(unsafe { carry.drift(&slot) }, Some(DVec3::ZERO));
        unsafe { carry.restore(&slot) };
        assert!(
            CALLS
                .lock()
                .unwrap()
                .contains(&(at, [-5340.0, 3460.0, 30.0, 0.0], true, true, true)),
            "given back through the game"
        );
    }

    /// Carried during the flight, given back as is at the end; another
    /// character (reloaded save) is never touched.
    #[test]
    fn character_is_carried_then_given_back() {
        let mut ped = Box::new(FakePed([0u8; 0x100]));
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&[7u8; 16]);
        let before = position(&ped);
        let slot: usize = std::ptr::from_ref(&*ped) as usize;
        let mut carry = unsafe { Carry::start(&slot, pose()) }.unwrap();
        unsafe { carry.hold(&slot, DVec3::new(100.0, 200.0, -6.0)) };
        assert_ne!(position(&ped), before);
        assert_eq!(position(&ped)[12..16], before[12..16]);
        unsafe { carry.restore(&slot) };
        assert_eq!(position(&ped), before);

        // the game overwrites the hiding place right after the give-back
        // (concurrent thread): the verification on the following frames puts it back
        let mut carry = unsafe { Carry::start(&slot, pose()) }.unwrap();
        unsafe { carry.hold(&slot, DVec3::new(100.0, 200.0, -6.0)) };
        let hidden = position(&ped);
        unsafe { carry.restore(&slot) };
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&hidden);
        assert!(unsafe { carry.check_returned(&slot) });
        assert_eq!(position(&ped), before);
        // once given back, the character who walks is not brought back
        ped.0[PED_POSITION] ^= 1;
        assert!(!unsafe { carry.check_returned(&slot) });
        assert_ne!(position(&ped), before);
        ped.0[PED_POSITION] ^= 1;

        // the global points elsewhere: nothing is written
        let mut carry = unsafe { Carry::start(&slot, pose()) }.unwrap();
        let other = Box::new(FakePed([0u8; 0x100]));
        let moved: usize = std::ptr::from_ref(&*other) as usize;
        unsafe { carry.hold(&moved, DVec3::new(1.0, 1.0, 1.0)) };
        unsafe { carry.restore(&moved) };
        assert_eq!(other.0, [0u8; 0x100]);
        // no character (loading): nothing to carry
        assert!(unsafe { Carry::start(&0usize, pose()) }.is_none());
    }

    /// Flight finished during a load: the character is given back as soon as
    /// they return, then verified; another character is not touched.
    #[test]
    fn give_back_deferred_until_the_character_returns() {
        let mut ped = Box::new(FakePed([0u8; 0x100]));
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&[7u8; 16]);
        let before = position(&ped);
        let real: usize = std::ptr::from_ref(&*ped) as usize;
        let slot_ptr: *mut usize = Box::into_raw(Box::new(real));
        let slot_va = slot_ptr as usize;
        let mut carry = unsafe { Carry::start(slot_ptr, pose()) }.unwrap();
        unsafe { carry.hold(slot_ptr, DVec3::new(100.0, 200.0, -6.0)) };
        let hidden = position(&ped);
        // loading: the global is null
        unsafe { slot_ptr.write(0) };
        let mut g = GiveBack::new(carry, slot_va);
        for _ in 0..500 {
            assert!(
                !unsafe { g.step() },
                "waiting for the character, without limit"
            );
        }
        assert_eq!(position(&ped), hidden);
        // they return: given back, then verified for RETURN_CHECK_FRAMES frames
        unsafe { slot_ptr.write(real) };
        assert!(!unsafe { g.step() });
        assert_eq!(position(&ped), before);
        ped.0[PED_POSITION..PED_POSITION + 16].copy_from_slice(&hidden);
        let mut done = 0;
        for n in 1..=RETURN_CHECK_FRAMES + 1 {
            if unsafe { g.step() } {
                done = n;
                break;
            }
        }
        assert_eq!(done, RETURN_CHECK_FRAMES);
        assert_eq!(position(&ped), before, "game overwrite corrected");

        // another character in their place: give up, nothing written
        let mut carry = unsafe { Carry::start(slot_ptr, pose()) }.unwrap();
        unsafe { carry.hold(slot_ptr, DVec3::new(1.0, 1.0, 1.0)) };
        let other = Box::new(FakePed([0u8; 0x100]));
        unsafe { slot_ptr.write(std::ptr::from_ref(&*other) as usize) };
        let mut g = GiveBack::new(carry, slot_va);
        assert!(unsafe { g.step() });
        assert_eq!(other.0, [0u8; 0x100]);
        drop(unsafe { Box::from_raw(slot_ptr) });
    }
}
