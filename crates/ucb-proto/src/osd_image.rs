// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's own OSD image, shared on the GPU (version 7): the bridge copies each frame into a
//! ring of [`OSD_SLOTS`] shared textures and signals a shared fence (*written*); GTA's overlay
//! samples the newest finished slot and signals a second shared fence (*read*) when done with it.
//! Neither side ever waits on the other: each slot is claimed through this block, the writer
//! skipping the slots GTA still reads, the reader the slots being rewritten.
//!
//! Claims are Dekker-style (sequentially consistent store, then load of the other side's word):
//! the writer marks a slot in progress (`slot_frame = 0`) then checks GTA's release value; the
//! reader stores its release value then checks the slot's frame is unchanged. At most one wins.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicU32, AtomicU64};

/// Textures in the ring.
pub const OSD_SLOTS: usize = 4;

/// The ring, as published by the bridge. All zero: no ring.
#[repr(C)]
#[derive(Default)]
pub struct OsdImage {
    /// Bumped (last) each time the bridge creates a ring; 0: none yet.
    pub generation: AtomicU32,
    pub width: AtomicU32,
    pub height: AtomicU32,
    /// `DXGI_FORMAT` of the textures.
    pub format: AtomicU32,
    /// LUID of the adapter Uncrashed renders on (low part | high part << 32).
    pub luid: AtomicU64,
    /// The *written* fence value of the frame held by each slot (0: none or being rewritten).
    pub slot_frame: [AtomicU64; OSD_SLOTS],
    /// Written by GTA: the *read* fence value after which it no longer samples each slot.
    pub release: [AtomicU64; OSD_SLOTS],
    /// Written by GTA: the generation it has opened.
    pub reader_generation: AtomicU32,
}

/// The shared objects of a ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsdObject {
    Texture(usize),
    Written,
    Read,
}

/// The name a ring object is exported under, unique per Uncrashed process and generation.
#[must_use]
pub fn osd_object_name(pid: u32, generation: u32, object: OsdObject) -> String {
    let what = match object {
        OsdObject::Texture(i) => format!("tex{i}"),
        OsdObject::Written => "written".to_owned(),
        OsdObject::Read => "read".to_owned(),
    };
    format!("Local\\ucb-osd-{pid}-{generation}-{what}")
}

impl OsdImage {
    /// Writer: takes `slot` for a new frame unless GTA still reads it (`read_completed` is the
    /// read fence's completed value).
    pub fn writer_claim(&self, slot: usize, read_completed: u64) -> bool {
        let before = self.slot_frame[slot].swap(0, SeqCst);
        if self.release[slot].load(SeqCst) <= read_completed {
            true
        } else {
            self.slot_frame[slot].store(before, SeqCst);
            false
        }
    }

    /// Writer: a slot for the next frame (claimed), never the newest one; `None`: skip this frame.
    pub fn writer_pick(&self, read_completed: u64) -> Option<usize> {
        let newest = self.newest(u64::MAX).map(|(s, _)| s);
        let start = newest.map_or(0, |s| s + 1);
        (0..OSD_SLOTS)
            .map(|k| (start + k) % OSD_SLOTS)
            .filter(|s| Some(*s) != newest)
            .find(|s| self.writer_claim(*s, read_completed))
    }

    /// Writer: `slot` now holds `frame` (signalled on the written fence).
    pub fn publish(&self, slot: usize, frame: u64) {
        self.slot_frame[slot].store(frame, SeqCst);
    }

    /// The slot holding the newest frame the GPU has finished writing (`written_completed`).
    #[must_use]
    pub fn newest(&self, written_completed: u64) -> Option<(usize, u64)> {
        (0..OSD_SLOTS)
            .map(|s| (s, self.slot_frame[s].load(SeqCst)))
            .filter(|(_, f)| *f != 0 && *f <= written_completed)
            .max_by_key(|(_, f)| *f)
    }

    /// Reader: claims the newest finished slot until the read fence reaches `release_value`.
    pub fn reader_claim(&self, written_completed: u64, release_value: u64) -> Option<(usize, u64)> {
        for _ in 0..2 {
            let (slot, frame) = self.newest(written_completed)?;
            self.release[slot].store(release_value, SeqCst);
            if self.slot_frame[slot].load(SeqCst) == frame {
                return Some((slot, frame));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    fn zeroed() -> OsdImage {
        OsdImage::default()
    }

    #[test]
    fn names() {
        assert_eq!(
            osd_object_name(42, 3, OsdObject::Texture(2)),
            "Local\\ucb-osd-42-3-tex2"
        );
        assert_eq!(
            osd_object_name(42, 3, OsdObject::Written),
            "Local\\ucb-osd-42-3-written"
        );
        assert_eq!(
            osd_object_name(42, 3, OsdObject::Read),
            "Local\\ucb-osd-42-3-read"
        );
    }

    #[test]
    fn newest_finished_slot_only() {
        let i = zeroed();
        i.publish(0, 5);
        i.publish(1, 6);
        assert_eq!(i.newest(5), Some((0, 5)));
        assert_eq!(i.newest(6), Some((1, 6)));
        assert_eq!(i.newest(4), None);
    }

    #[test]
    fn writer_skips_newest_and_released_slots() {
        let i = zeroed();
        i.publish(0, 1);
        i.release[1].store(10, SeqCst);
        assert_eq!(i.writer_pick(9), Some(2));
        assert_eq!(
            i.slot_frame[2].load(SeqCst),
            0,
            "claimed slot marked in progress"
        );
    }

    #[test]
    fn no_free_slot() {
        let i = zeroed();
        i.publish(0, 1);
        for s in 1..OSD_SLOTS {
            i.release[s].store(10, SeqCst);
        }
        assert_eq!(i.writer_pick(9), None);
    }

    #[test]
    fn reader_claim_beats_writer() {
        let i = zeroed();
        i.publish(0, 1);
        i.publish(1, 2);
        assert_eq!(i.reader_claim(2, 7), Some((1, 2)));
        i.publish(2, 3);
        assert!(!i.writer_claim(1, 6), "GTA holds slot 1 until 7");
        assert_eq!(i.slot_frame[1].load(SeqCst), 2, "frame value restored");
    }

    #[test]
    fn writer_claim_beats_reader() {
        let i = zeroed();
        i.publish(0, 1);
        assert!(i.writer_claim(0, 0));
        assert_eq!(i.reader_claim(1, 7), None);
    }

    #[test]
    fn layout_version() {
        assert_eq!(crate::PROTO_VERSION, 11);
    }
}
