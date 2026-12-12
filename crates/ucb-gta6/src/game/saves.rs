// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's autosaves are refused during a flight (`docs/re-notes.md` § 19): whatever happens
//! while the drone flies, quitting the game leaves the save as it was. The game's autosave
//! command checks a "saving off" byte before queueing a save; the mod sets it on every flying
//! frame (the game may write it too) and gives back the value it found at takeoff when the
//! flight ends, or after a panic. Nothing is written to disk.

use crate::game::addresses::{AUTOSAVE_REQUEST, AUTOSAVE_REQUEST_CHECK, SAVING_OFF};
use crate::image::TitleImage;

/// The game's "saving off" byte, held during a flight.
#[derive(Debug)]
pub struct SavesOff {
    /// Address of the byte.
    flag: usize,
    /// Its value when the flight began, while the mod holds it.
    before: Option<u8>,
}

impl SavesOff {
    /// The byte, if the autosave request still checks it there.
    ///
    /// # Safety
    /// `image` is this process's game image.
    #[must_use]
    pub unsafe fn find(image: &TitleImage) -> Option<SavesOff> {
        let (at, code) = AUTOSAVE_REQUEST_CHECK;
        // SAFETY: the image is mapped (caller's contract).
        unsafe { image.holds(AUTOSAVE_REQUEST + at as u64, code) }.then(|| SavesOff {
            flag: image.va(SAVING_OFF),
            before: None,
        })
    }

    /// Autosaves refused (call on every flying frame).
    ///
    /// # Safety
    /// On the game's update thread; `flag` is the game's byte (or a test's).
    pub unsafe fn hold_off(&mut self) {
        let flag = self.flag as *mut u8;
        if self.before.is_none() {
            // SAFETY: caller's contract.
            self.before = Some(unsafe { flag.read_volatile() });
            tracing::info!("autosaves off while flying");
        }
        // SAFETY: caller's contract.
        unsafe { flag.write_volatile(1) };
    }

    /// The value found at takeoff given back (autosaves allowed again if they were).
    ///
    /// # Safety
    /// As [`SavesOff::hold_off`].
    pub unsafe fn give_back(&mut self) {
        if let Some(v) = self.before.take() {
            // SAFETY: caller's contract.
            unsafe { (self.flag as *mut u8).write_volatile(v) };
            tracing::info!(
                "autosaves back as they were ({})",
                if v == 0 { "on" } else { "off" }
            );
        }
    }

    /// The mod holds the autosaves off.
    #[must_use]
    pub fn held(&self) -> bool {
        self.before.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saves(byte: &mut u8) -> SavesOff {
        SavesOff {
            flag: std::ptr::from_mut(byte) as usize,
            before: None,
        }
    }

    #[test]
    fn off_while_flying_then_as_before() {
        let mut byte = 0u8;
        let mut s = saves(&mut byte);
        unsafe { s.hold_off() };
        assert!(s.held());
        assert_eq!(unsafe { (s.flag as *const u8).read() }, 1);
        // the game clears it meanwhile: set again on the next frame
        unsafe { (s.flag as *mut u8).write(0) };
        unsafe { s.hold_off() };
        assert_eq!(unsafe { (s.flag as *const u8).read() }, 1);
        unsafe { s.give_back() };
        assert!(!s.held());
        assert_eq!(byte, 0, "autosaves on again");
    }

    /// Saving was already off at takeoff (the game's own reason): it stays off.
    #[test]
    fn already_off_stays_off() {
        let mut byte = 1u8;
        let mut s = saves(&mut byte);
        unsafe { s.hold_off() };
        unsafe { s.give_back() };
        assert_eq!(byte, 1);
    }

    /// Given back once: a later landing or panic changes nothing.
    #[test]
    fn given_back_once() {
        let mut byte = 0u8;
        let mut s = saves(&mut byte);
        unsafe { s.give_back() };
        assert_eq!(byte, 0);
        unsafe { s.hold_off() };
        unsafe { s.give_back() };
        unsafe { (s.flag as *mut u8).write(1) };
        unsafe { s.give_back() };
        assert_eq!(byte, 1, "the game's later value kept");
    }

    #[test]
    fn other_code_is_refused() {
        let mem = vec![0u8; 0x0a00_0000];
        let image = TitleImage {
            base: mem.as_ptr() as usize,
            size: mem.len(),
        };
        assert!(unsafe { SavesOff::find(&image) }.is_none());
    }
}
