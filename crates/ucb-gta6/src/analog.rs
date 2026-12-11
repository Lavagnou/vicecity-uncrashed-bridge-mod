// SPDX-License-Identifier: GPL-3.0-or-later
//! The analog video look's glitches, decided on the CPU and drawn by `shaders/analog.hlsl`:
//! short bursts every two seconds or so, with dashes and stronger noise, now and then rows
//! shifted sideways or bands of colour. Timings and sizes measured on captures of Uncrashed
//! (`tools/analog_fit.py`, docs/testing/analog.md).

/// Video frames per second of the analog look: its noise and glitches change at this pace,
/// whatever the screen's refresh rate.
pub const VIDEO_FPS: u64 = 60;

/// A band of colour across the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Band {
    /// Top and bottom, fractions of the screen height (`y1 <= y0`: no band).
    pub y0: f32,
    pub y1: f32,
    /// Length of the band's segments of one colour (pixels of a 720-line screen).
    pub segment: f32,
}

/// What the shader needs for one video frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnalogFrame {
    /// Seed of this frame's noise.
    pub video_frame: u32,
    /// 0: quiet; up to 1: dashes and stronger noise.
    pub glitch: f32,
    /// Rows shifted sideways (spread, pixels of a 720-line screen; 0: none).
    pub jitter: f32,
    pub bands: [Band; MAX_BANDS],
}

pub const MAX_BANDS: usize = 4;

/// Frames between the starts of two bursts.
const INTERVAL: (u64, u64) = (90, 150);
/// Frames of a burst.
const LENGTH: (u64, u64) = (8, 13);
/// Chance that a burst shifts rows (for `JITTER_FRAMES` frames), and their spread.
const JITTER_CHANCE: f64 = 0.25;
const JITTER_FRAMES: u64 = 3;
const JITTER_PX: f32 = 4.0;
/// Chance that a burst shows bands of colour (one frame).
const BANDS_CHANCE: f64 = 0.5;
/// Band height, fractions of the screen height (about 30 lines); some bands are two of them.
const BAND_HEIGHT: (f32, f32) = (0.038, 0.044);
const BAND_DOUBLE_CHANCE: f32 = 0.2;
/// Length of a band's segments of one colour (pixels of a 720-line screen).
const BAND_SEGMENT: (f32, f32) = (45.0, 155.0);

/// A burst being shown.
#[derive(Clone, Copy, Debug)]
struct Burst {
    start: u64,
    len: u64,
    jitter_from: Option<u64>,
    bands_at: Option<u64>,
}

/// The glitches over time.
#[derive(Debug)]
pub struct Glitches {
    seed: u64,
    rng: u64,
    burst: Burst,
}

/// SplitMix64: a small, good hash of a 64-bit value.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Uniform in [0, 1) from a hash.
fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

impl Glitches {
    #[must_use]
    pub fn new(seed: u64) -> Glitches {
        let mut g = Glitches {
            seed,
            rng: mix(seed),
            burst: Burst {
                start: 0,
                len: 0,
                jitter_from: None,
                bands_at: None,
            },
        };
        let first = g.between(INTERVAL.0 / 2, INTERVAL.1);
        g.burst = g.plan(first);
        g
    }

    fn next(&mut self) -> u64 {
        self.rng = mix(self.rng);
        self.rng
    }

    /// Uniform integer in [lo, hi].
    fn between(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }

    fn plan(&mut self, start: u64) -> Burst {
        let len = self.between(LENGTH.0, LENGTH.1);
        let jitter_from = (unit(self.next()) < JITTER_CHANCE)
            .then(|| start + self.between(1, len - JITTER_FRAMES));
        let bands_at = (unit(self.next()) < BANDS_CHANCE).then(|| start + self.between(1, len - 1));
        Burst {
            start,
            len,
            jitter_from,
            bands_at,
        }
    }

    /// The look of `video_frame`. Frames come in increasing order; the same frame (a screen
    /// faster than the video) gives the same look.
    pub fn frame(&mut self, video_frame: u64) -> AnalogFrame {
        while video_frame >= self.burst.start + self.burst.len {
            let start = self.burst.start + self.between(INTERVAL.0, INTERVAL.1);
            self.burst = self.plan(start);
        }
        let mut out = AnalogFrame {
            video_frame: video_frame as u32,
            ..AnalogFrame::default()
        };
        let b = self.burst;
        if video_frame < b.start {
            return out;
        }
        let h = |k: u64| mix(self.seed ^ mix(video_frame.wrapping_mul(8).wrapping_add(k)));
        out.glitch = (0.2 + 0.8 * unit(h(1))) as f32;
        if let Some(j) = b.jitter_from
            && (j..j + JITTER_FRAMES).contains(&video_frame)
        {
            out.jitter = JITTER_PX * (0.6 + 0.8 * unit(h(2)) as f32);
            out.glitch = 1.0;
        }
        if b.bands_at == Some(video_frame) {
            let n = 2 + (h(3) % 3) as usize;
            for (i, band) in out.bands.iter_mut().take(n).enumerate() {
                let r = |k: u64| unit(h(16 + 4 * i as u64 + k)) as f32;
                let one = BAND_HEIGHT.0 + (BAND_HEIGHT.1 - BAND_HEIGHT.0) * r(0);
                let height = if r(2) < BAND_DOUBLE_CHANCE {
                    2.0 * one
                } else {
                    one
                };
                // spread down the screen: one band per slice
                let slice = 1.0 / n as f32;
                let y0 = (i as f32 + r(1) * 0.8) * slice;
                *band = Band {
                    y0,
                    y1: (y0 + height).min(1.0),
                    segment: BAND_SEGMENT.0 + (BAND_SEGMENT.1 - BAND_SEGMENT.0) * r(3),
                };
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(seed: u64, frames: u64) -> Vec<AnalogFrame> {
        let mut g = Glitches::new(seed);
        (0..frames).map(|f| g.frame(f)).collect()
    }

    /// The bursts of a run: (first frame, frames).
    fn bursts(fr: &[AnalogFrame]) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (i, f) in fr.iter().enumerate() {
            if f.glitch > 0.0 {
                match out.last_mut() {
                    Some((s, n)) if *s + *n == i => *n += 1,
                    _ => out.push((i, 1)),
                }
            }
        }
        out
    }

    /// A screen faster than the video shows the same frame several times: the same look.
    #[test]
    fn the_same_video_frame_looks_the_same() {
        let mut g = Glitches::new(5);
        for f in 0..2000 {
            let a = g.frame(f);
            assert_eq!(g.frame(f), a, "frame {f}");
            assert_eq!(a.video_frame, f as u32);
        }
    }

    /// Measured on Uncrashed: a burst every 1.5 to 2.5 s, of 8 to 13 frames, quiet in between.
    #[test]
    fn bursts_every_two_seconds_or_so() {
        let fr = run(1, 60 * VIDEO_FPS);
        let b = bursts(&fr);
        assert!(
            (24..=40).contains(&b.len()),
            "{} bursts in a minute",
            b.len()
        );
        for w in b.windows(2) {
            let gap = (w[1].0 - w[0].0) as u64;
            assert!(
                (INTERVAL.0..=INTERVAL.1).contains(&gap),
                "{gap} frames between bursts"
            );
        }
        for &(_, n) in &b {
            assert!(
                (LENGTH.0..=LENGTH.1).contains(&(n as u64)),
                "a burst of {n} frames"
            );
        }
        for f in fr.iter().filter(|f| f.glitch == 0.0) {
            assert_eq!(f.jitter, 0.0);
            assert!(
                f.bands.iter().all(|b| b.y1 <= b.y0),
                "bands outside a burst"
            );
        }
    }

    /// Rows shifted in about a quarter of the bursts, for three frames; bands in about half,
    /// for one frame, two to four of them, each about 30 lines high (some twice that).
    #[test]
    fn shifted_rows_and_bands_now_and_then() {
        let fr = run(2, 600 * VIDEO_FPS);
        let b = bursts(&fr);
        let (mut jittered, mut banded) = (0, 0);
        for &(s, n) in &b {
            let frames = &fr[s..s + n];
            let j = frames.iter().filter(|f| f.jitter > 0.0).count();
            assert!(j == 0 || j == JITTER_FRAMES as usize, "{j} shifted frames");
            jittered += usize::from(j > 0);
            let with_bands: Vec<_> = frames
                .iter()
                .filter(|f| f.bands.iter().any(|b| b.y1 > b.y0))
                .collect();
            assert!(with_bands.len() <= 1);
            banded += with_bands.len();
            for f in with_bands {
                let shown: Vec<_> = f.bands.iter().filter(|b| b.y1 > b.y0).collect();
                assert!((2..=4).contains(&shown.len()));
                for band in shown {
                    let h = band.y1 - band.y0;
                    assert!(band.y0 >= 0.0 && band.y1 <= 1.0);
                    assert!(h <= 2.0 * BAND_HEIGHT.1 + 1e-6, "{h}");
                    assert!((BAND_SEGMENT.0..=BAND_SEGMENT.1).contains(&band.segment));
                }
            }
        }
        let share = |n: usize| n as f64 / b.len() as f64;
        assert!(
            (0.18..0.32).contains(&share(jittered)),
            "{}",
            share(jittered)
        );
        assert!((0.4..0.6).contains(&share(banded)), "{}", share(banded));
    }

    #[test]
    fn another_seed_other_glitches() {
        assert_ne!(bursts(&run(1, 3000)), bursts(&run(2, 3000)));
    }
}
