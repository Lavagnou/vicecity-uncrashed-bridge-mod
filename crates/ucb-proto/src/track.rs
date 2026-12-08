// SPDX-License-Identifier: GPL-3.0-or-later
//! Recorded input sequence, replayed by the bridge itself in simulated time (exact replay, with no
//! round trip to the client on every frame).

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, Ordering};

/// Maximum number of rows (about 33 s at one row every 2 ms).
pub const MAX_TRACK_ROWS: usize = 16_384;

/// One row: simulated time (s, since `DroneReady`) and raw axes (same meaning as
/// `DroneState::raw_axes`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct TrackRow {
    pub t: f64,
    pub axes: [f32; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackError {
    TooLong,
}

/// The shared sequence. Protocol: the client writes it **before** sending `Command::PlayTrack`,
/// and does not rewrite it while the bridge reads it (the bridge copies it on receiving the command).
#[repr(C)]
pub struct InputTrack {
    len: AtomicU32,
    _pad: u32,
    rows: UnsafeCell<[TrackRow; MAX_TRACK_ROWS]>,
}

// SAFETY: the rows are written only by the client, before `len` is published (Release), and
// read by the bridge after it reads `len` (Acquire); see the protocol above.
unsafe impl Sync for InputTrack {}

impl InputTrack {
    /// Writes the sequence (clearing the previous one first).
    ///
    /// # Safety
    /// Sole writer, and the bridge does not read during the write (protocol above).
    pub unsafe fn write(&self, rows: &[TrackRow]) -> Result<(), TrackError> {
        if rows.len() > MAX_TRACK_ROWS {
            return Err(TrackError::TooLong);
        }
        self.len.store(0, Ordering::Release);
        let dst = self.rows.get().cast::<TrackRow>();
        for (i, r) in rows.iter().enumerate() {
            // SAFETY: `i < MAX_TRACK_ROWS`; function contract.
            unsafe { dst.add(i).write_volatile(*r) };
        }
        self.len.store(rows.len() as u32, Ordering::Release);
        Ok(())
    }

    /// Copy of the published sequence.
    pub fn read(&self) -> Vec<TrackRow> {
        let n = (self.len.load(Ordering::Acquire) as usize).min(MAX_TRACK_ROWS);
        let src = self.rows.get().cast::<TrackRow>();
        // SAFETY: `n` rows published by `write` (Release/Acquire), within bounds.
        (0..n)
            .map(|i| unsafe { src.add(i).read_volatile() })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn boxed() -> Box<InputTrack> {
        let layout = std::alloc::Layout::new::<InputTrack>();
        // SAFETY: zero is valid for every field; layout of `InputTrack`.
        unsafe { Box::from_raw(std::alloc::alloc_zeroed(layout).cast::<InputTrack>()) }
    }
}

/// The row to apply at simulated time `t`: the last one whose time is <= `t`. `None` before the
/// first row and after the end (last row + one interval).
pub fn row_at(times: &[f64], t: f64) -> Option<usize> {
    let last = *times.last()?;
    let step = match times.len() {
        1 => 0.0,
        n => last - times[n - 2],
    };
    if t > last + step {
        return None;
    }
    times.partition_point(|&r| r <= t).checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: f64, throttle: f32) -> TrackRow {
        TrackRow {
            t,
            axes: [throttle, 0., 0., 0., 1., 0., 0., 0.],
        }
    }

    #[test]
    fn sequence_written_then_read() {
        let track = InputTrack::boxed();
        assert!(track.read().is_empty());
        let rows = vec![row(0.0, -1.0), row(0.002, 0.3)];
        // SAFETY: sole writer, no reader during the write.
        unsafe { track.write(&rows) }.unwrap();
        assert_eq!(track.read(), rows);
    }

    #[test]
    fn too_long_sequence_rejected() {
        let track = InputTrack::boxed();
        let rows = vec![row(0.0, 0.0); MAX_TRACK_ROWS + 1];
        // SAFETY: sole writer.
        assert_eq!(unsafe { track.write(&rows) }, Err(TrackError::TooLong));
        assert!(track.read().is_empty());
    }

    #[test]
    fn row_at_simulated_time() {
        let t = [0.0, 0.007, 0.014, 0.021];
        assert_eq!(row_at(&t, 0.0), Some(0));
        assert_eq!(row_at(&t, 0.010), Some(1));
        assert_eq!(row_at(&t, 0.014), Some(2));
        assert_eq!(row_at(&t, 0.021), Some(3));
        // replay ends one row past the last one
        assert_eq!(row_at(&t, 0.5), None);
        assert_eq!(row_at(&[], 0.0), None);
    }
}
