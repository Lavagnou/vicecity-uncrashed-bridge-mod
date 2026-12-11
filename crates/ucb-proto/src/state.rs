// SPDX-License-Identifier: GPL-3.0-or-later
//! State published by the bridge, status and header of the shared memory.

use crate::command::VideoSystem;
use crate::seqlock::SeqLock;
use crate::{MAGIC, PROTO_VERSION};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Where the bridge stands. Written by the bridge only.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeStatus {
    Absent = 0,
    Injected = 1,
    ReflectionReady = 2,
    WorldReady = 3,
    DroneReady = 4,
    Paused = 5,
    Flying = 6,
    Incompatible = 100,
    Failed = 101,
}

impl BridgeStatus {
    /// Unknown value -> `Failed`: a client must never trust a state it does not know.
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Absent,
            1 => Self::Injected,
            2 => Self::ReflectionReady,
            3 => Self::WorldReady,
            4 => Self::DroneReady,
            5 => Self::Paused,
            6 => Self::Flying,
            100 => Self::Incompatible,
            _ => Self::Failed,
        }
    }
}

/// `DroneState::lens_k` when Uncrashed has not set the strength of its lens.
pub const LENS_UNKNOWN: f32 = -1.0;

/// One Uncrashed simulation step, in Unreal's frame and units (cm, XYZW quaternions).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct DroneState {
    pub step: u64,
    pub sim_time_s: f64,
    pub pos_cm: [f32; 3],
    pub rot_xyzw: [f32; 4],
    pub vel_cm_s: [f32; 3],
    pub cam_pos_cm: [f32; 3],
    pub cam_rot_xyzw: [f32; 4],
    pub cam_hfov_deg: f32,
    /// Strength of Uncrashed's lens distortion (its `warp` setting; 0: none;
    /// [`LENS_UNKNOWN`]: not set, as with an official drone, while Uncrashed still draws it).
    pub lens_k: f32,
    /// Raw radio axes, before any Uncrashed processing: `[0..4]` throttle, roll, pitch, yaw
    /// (-1..1); `[4]` Arm button (-1 released, +1 pressed); `[5..8]` turtle, reset and respawn-point
    /// buttons (the mod's controls only; 0 in what the bridge publishes).
    pub raw_axes: [f32; 8],
    pub armed: u8,
    pub crashed: u8,
    /// 1 while the drone is not yet ready to fly: Uncrashed's settings not loaded, the drone
    /// asked for not yet loaded, or its build still being computed.
    pub setting_up: u8,
    pub _pad: u8,
    /// Uncrashed's own flight settings for this player, as read before the mod changed any.
    pub uncrashed: UncrashedSettings,
    /// Unreal z (cm) of the lowest surface below the drone (down to 300 m); NaN: unknown.
    pub ground_cm: f32,
    /// Unreal z (cm) of the first surface below the drone (down to 300 m); NaN: unknown.
    pub floor_cm: f32,
}

/// Uncrashed's own flight settings (the "Uncrashed: …" values of the mod's menu). All zero
/// (a fresh shared region) means nothing known yet.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct UncrashedSettings {
    /// `EDamageSensitivity` (0..=3).
    damage: u8,
    infinite_battery: u8,
    /// Which values are known: bits [`KNOWN_DAMAGE`] etc.
    known: u8,
    /// `VideoSignalType`: a [`VideoSystem`] value.
    video: u8,
    cam_angle_deg: f32,
    volume: f32,
}

const KNOWN_DAMAGE: u8 = 1;
const KNOWN_BATTERY: u8 = 2;
const KNOWN_ANGLE: u8 = 4;
const KNOWN_VOLUME: u8 = 8;
const KNOWN_VIDEO: u8 = 16;

impl UncrashedSettings {
    #[must_use]
    pub fn known(damage: u8, infinite_battery: bool, cam_angle_deg: f32, volume: f32) -> Self {
        let mut s = Self::default();
        s.set_damage(damage);
        s.set_infinite_battery(infinite_battery);
        s.set_cam_angle_deg(cam_angle_deg);
        s.set_volume(volume);
        s
    }

    pub fn set_damage(&mut self, d: u8) {
        if d < crate::DAMAGE_LEVELS {
            self.damage = d;
            self.known |= KNOWN_DAMAGE;
        }
    }

    pub fn set_infinite_battery(&mut self, b: bool) {
        self.infinite_battery = u8::from(b);
        self.known |= KNOWN_BATTERY;
    }

    pub fn set_cam_angle_deg(&mut self, a: f32) {
        if a.is_finite() {
            self.cam_angle_deg = a;
            self.known |= KNOWN_ANGLE;
        }
    }

    pub fn set_volume(&mut self, v: f32) {
        if v.is_finite() && v >= 0.0 {
            self.volume = v;
            self.known |= KNOWN_VOLUME;
        }
    }

    #[must_use]
    pub fn damage(&self) -> Option<u8> {
        (self.known & KNOWN_DAMAGE != 0).then_some(self.damage)
    }

    #[must_use]
    pub fn infinite_battery(&self) -> Option<bool> {
        (self.known & KNOWN_BATTERY != 0).then_some(self.infinite_battery != 0)
    }

    #[must_use]
    pub fn cam_angle_deg(&self) -> Option<f32> {
        (self.known & KNOWN_ANGLE != 0).then_some(self.cam_angle_deg)
    }

    #[must_use]
    pub fn volume(&self) -> Option<f32> {
        (self.known & KNOWN_VOLUME != 0).then_some(self.volume)
    }

    pub fn set_video(&mut self, v: VideoSystem) {
        self.video = v as u8;
        self.known |= KNOWN_VIDEO;
    }

    #[must_use]
    pub fn video(&self) -> Option<VideoSystem> {
        if self.known & KNOWN_VIDEO == 0 {
            return None;
        }
        VideoSystem::from_u8(self.video)
    }
}

/// Size of the message (UTF-8, 0-terminated).
pub const MESSAGE_LEN: usize = 256;
/// Read attempts on a seqlock before giving up (far more than a write ever needs).
pub const TRY_READS: u32 = 100_000;

/// Start of the shared region. `magic` and `version` are at bytes 0 and 4.
#[repr(C)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub status: AtomicU32,
    /// Client clock in ms, for the bridge's watchdog.
    pub client_heartbeat_ms: AtomicU64,
    /// Bridge clock in ms, updated every tick.
    pub bridge_heartbeat_ms: AtomicU64,
    pub message: SeqLock<[u8; MESSAGE_LEN]>,
    /// Counts the times the bridge forgot GTA's city (level change, drone reloaded): the
    /// client sends it all again when it changes.
    pub city_epoch: AtomicU32,
}

impl Header {
    pub const fn new() -> Self {
        Self {
            magic: MAGIC,
            version: PROTO_VERSION,
            status: AtomicU32::new(BridgeStatus::Absent as u32),
            client_heartbeat_ms: AtomicU64::new(0),
            bridge_heartbeat_ms: AtomicU64::new(0),
            message: SeqLock::new([0; MESSAGE_LEN]),
            city_epoch: AtomicU32::new(0),
        }
    }

    pub fn status(&self) -> BridgeStatus {
        BridgeStatus::from_u32(self.status.load(Ordering::Acquire))
    }

    pub fn set_status(&self, s: BridgeStatus) {
        self.status.store(s as u32, Ordering::Release);
    }

    /// Writes `text`, truncated on a character boundary to `MESSAGE_LEN - 1` bytes.
    pub fn set_message(&self, text: &str) {
        let mut end = text.len().min(MESSAGE_LEN - 1);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut buf = [0u8; MESSAGE_LEN];
        buf[..end].copy_from_slice(&text.as_bytes()[..end]);
        self.message.write(buf);
    }

    /// The bridge's message (empty if unreadable: never an endless wait).
    pub fn message(&self) -> String {
        let Some(buf) = self.message.try_read(TRY_READS) else {
            return String::new();
        };
        let end = buf.iter().position(|&b| b == 0).unwrap_or(MESSAGE_LEN);
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }
}

impl Default for Header {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod uncrashed_settings_tests {
    use super::*;

    /// Before the bridge has read Uncrashed's values, every one is unknown.
    #[test]
    fn uncrashed_settings_unknown_by_default() {
        let u = DroneState::default().uncrashed;
        assert_eq!(u.damage(), None);
        assert_eq!(u.infinite_battery(), None);
        assert_eq!(u.cam_angle_deg(), None);
        assert_eq!(u.volume(), None);
        assert_eq!(u.video(), None);
        let known = UncrashedSettings::known(2, false, 25.0, 0.6);
        assert_eq!(known.damage(), Some(2));
        assert_eq!(known.infinite_battery(), Some(false));
        assert_eq!(known.cam_angle_deg(), Some(25.0));
        assert_eq!(known.volume(), Some(0.6));
        assert_eq!(known.video(), None);
        let mut with_video = known;
        with_video.set_video(VideoSystem::Analog);
        assert_eq!(with_video.video(), Some(VideoSystem::Analog));
        assert_eq!(with_video.damage(), Some(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_status_gives_failed() {
        assert_eq!(BridgeStatus::from_u32(42), BridgeStatus::Failed);
        assert_eq!(BridgeStatus::from_u32(4), BridgeStatus::DroneReady);
        assert_eq!(BridgeStatus::from_u32(100), BridgeStatus::Incompatible);
    }

    #[test]
    fn message_written_and_read() {
        let h = Header::new();
        h.set_message("missing: BetaflightComponent");
        assert_eq!(h.message(), "missing: BetaflightComponent");
    }

    #[test]
    fn message_truncated_on_a_utf8_boundary() {
        let h = Header::new();
        h.set_message(&"é".repeat(200)); // 400 bytes
        let m = h.message();
        assert!(m.len() <= 255);
        assert!(m.chars().all(|c| c == 'é'));
    }
}
