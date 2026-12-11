// SPDX-License-Identifier: GPL-3.0-or-later
//! Commands sent to the bridge, and their encoding in a 512-byte slot.
//!
//! Hand-written little-endian encoding: `tag` says which variant, `len` is the useful size of `bytes`.

/// Useful size of a slot.
pub const PAYLOAD_LEN: usize = 504;
/// Maximum length of a build name, in UTF-8 bytes.
pub const MAX_NAME_LEN: usize = 480;

/// Which of the player's builds to load.
#[derive(Clone, Debug, PartialEq)]
pub enum DroneSource {
    /// `SaveGames\Drone\Current\Current\Current.drone`
    Current,
    /// Name of the folder under `SaveGames\Drone\User`.
    User(String),
    /// Official drone: row of `DT_DroneBuild_Presets` (see [`crate::presets`]).
    Preset(String),
}

/// The drone's rates, in Uncrashed's units (`DroneRatesSettings`, RE notes § 14).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightRates {
    /// `ERatesType`: 0 Betaflight, 1 Actual, 2 Raceflight, 3 Kiss, 4 Quickrate.
    pub kind: u8,
    /// Roll, pitch, yaw: `[rc_rate, rate, expo]` (Betaflight: RC rate, super rate, RC expo;
    /// Actual: center sensitivity, max rate, expo).
    pub axes: [[f32; 3]; 3],
    pub throttle_mid: f32,
    pub throttle_expo: f32,
    pub throttle_hover: f32,
}

/// The drone's flight settings, in Uncrashed's terms (RE notes § 15), applied in memory only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightSettings {
    /// `EDamageSensitivity` of the propellers: 0 None, 1 Low, 2 Medium, 3 High.
    pub damage: u8,
    /// The battery never drains (Uncrashed's `SimulateBattery` off).
    pub infinite_battery: bool,
    /// Camera uptilt, degrees.
    pub cam_angle_deg: f32,
    /// Volume of the drone's sound ("effects"), 0..1.
    pub volume: f32,
    /// The camera's video system.
    pub video: VideoSystem,
}

/// The camera's video system, Uncrashed's `VideoSignalType` values.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoSystem {
    /// An analog video link: noise, colour bleed, glitches now and then.
    Analog = 0,
    /// A digital link: the image as rendered.
    #[default]
    Digital = 1,
}

impl VideoSystem {
    /// From Uncrashed's value; `None` for any other.
    #[must_use]
    pub fn from_u8(v: u8) -> Option<VideoSystem> {
        match v {
            0 => Some(VideoSystem::Analog),
            1 => Some(VideoSystem::Digital),
            _ => None,
        }
    }
}

/// Number of propeller damage levels (`EDamageSensitivity`).
pub const DAMAGE_LEVELS: u8 = 4;

/// Number of rates types (`ERatesType`).
pub const RATES_TYPES: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShapeKind {
    Box { half_cm: [f32; 3] },
}

/// A world collision shape, placed in Uncrashed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeDesc {
    pub id: u32,
    pub kind: ShapeKind,
    pub pos_cm: [f32; 3],
    pub rot_xyzw: [f32; 4],
    pub material: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    LoadDrone(DroneSource),
    Place {
        pos_cm: [f32; 3],
        yaw_deg: f32,
    },
    SetPaused(bool),
    AddShape(ShapeDesc),
    RemoveShape {
        id: u32,
    },
    /// Overrides the raw radio axes (replay) until `ReleaseAxes`.
    RawAxes([f32; 8]),
    ReleaseAxes,
    /// Replays the sequence written in `Shared::track`, in simulated time, until its end.
    PlayTrack,
    /// Rates applied to the drone now and each time it appears.
    SetRates(FlightRates),
    /// Flight settings applied to the drone now and each time it appears.
    SetFlightSettings(FlightSettings),
    /// A mesh written in `Shared::meshes` at `span`: the bridge copies it, then releases it.
    DefineMesh {
        mesh: u64,
        span: crate::geometry::PoolSpan,
    },
    /// No body uses `mesh` any more.
    ForgetMesh {
        mesh: u64,
    },
    /// A body of `mesh`, placed (moved later through `Shared::moves` if it moves).
    PlaceBody {
        body: u64,
        mesh: u64,
        pos_cm: [f32; 3],
        rot_xyzw: [f32; 4],
    },
    RemoveBody {
        body: u64,
    },
    /// Every body goes (end of a flight); the meshes stay.
    ClearBodies,
    Shutdown,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawCommand {
    pub tag: u32,
    pub len: u32,
    pub bytes: [u8; PAYLOAD_LEN],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    TooLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    UnknownTag(u32),
    BadLength,
    BadUtf8,
    BadValue,
}

mod tag {
    pub const LOAD_CURRENT: u32 = 1;
    pub const LOAD_USER: u32 = 2;
    pub const PLACE: u32 = 3;
    pub const SET_PAUSED: u32 = 4;
    pub const ADD_SHAPE: u32 = 5;
    pub const REMOVE_SHAPE: u32 = 6;
    pub const RAW_AXES: u32 = 7;
    pub const RELEASE_AXES: u32 = 8;
    pub const SHUTDOWN: u32 = 9;
    pub const PLAY_TRACK: u32 = 10;
    pub const SET_RATES: u32 = 11;
    pub const LOAD_PRESET: u32 = 12;
    pub const SET_FLIGHT_SETTINGS: u32 = 13;
    pub const DEFINE_MESH: u32 = 14;
    pub const FORGET_MESH: u32 = 15;
    pub const PLACE_BODY: u32 = 16;
    pub const REMOVE_BODY: u32 = 17;
    pub const CLEAR_BODIES: u32 = 18;
    pub const SHAPE_BOX: u32 = 1;
}

struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        if self.0.len() < N {
            return Err(DecodeError::BadLength);
        }
        let (head, rest) = self.0.split_at(N);
        self.0 = rest;
        Ok(head.try_into().expect("length checked"))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.take::<4>().map(u32::from_le_bytes)
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        self.take::<2>().map(u16::from_le_bytes)
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        self.take::<8>().map(u64::from_le_bytes)
    }
    fn f32s<const N: usize>(&mut self) -> Result<[f32; N], DecodeError> {
        let mut out = [0f32; N];
        for x in &mut out {
            *x = f32::from_le_bytes(self.take::<4>()?);
        }
        Ok(out)
    }
    fn end(&self) -> Result<(), DecodeError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::BadLength)
        }
    }
}

impl Command {
    pub fn encode(&self) -> Result<RawCommand, EncodeError> {
        let mut w = Writer(Vec::with_capacity(64));
        let t = match self {
            Command::LoadDrone(DroneSource::Current) => tag::LOAD_CURRENT,
            Command::LoadDrone(DroneSource::User(name) | DroneSource::Preset(name)) => {
                if name.len() > MAX_NAME_LEN {
                    return Err(EncodeError::TooLong);
                }
                w.0.extend_from_slice(name.as_bytes());
                if matches!(self, Command::LoadDrone(DroneSource::User(_))) {
                    tag::LOAD_USER
                } else {
                    tag::LOAD_PRESET
                }
            }
            Command::Place { pos_cm, yaw_deg } => {
                w.f32s(pos_cm);
                w.f32s(&[*yaw_deg]);
                tag::PLACE
            }
            Command::SetPaused(p) => {
                w.u32(u32::from(*p));
                tag::SET_PAUSED
            }
            Command::AddShape(s) => {
                w.u32(s.id);
                match s.kind {
                    ShapeKind::Box { half_cm } => {
                        w.u32(tag::SHAPE_BOX);
                        w.f32s(&half_cm);
                    }
                }
                w.f32s(&s.pos_cm);
                w.f32s(&s.rot_xyzw);
                w.u16(s.material);
                tag::ADD_SHAPE
            }
            Command::RemoveShape { id } => {
                w.u32(*id);
                tag::REMOVE_SHAPE
            }
            Command::RawAxes(a) => {
                w.f32s(a);
                tag::RAW_AXES
            }
            Command::ReleaseAxes => tag::RELEASE_AXES,
            Command::PlayTrack => tag::PLAY_TRACK,
            Command::SetRates(r) => {
                w.u32(u32::from(r.kind));
                for a in &r.axes {
                    w.f32s(a);
                }
                w.f32s(&[r.throttle_mid, r.throttle_expo, r.throttle_hover]);
                tag::SET_RATES
            }
            Command::SetFlightSettings(s) => {
                w.u32(u32::from(s.damage));
                w.u32(u32::from(s.infinite_battery));
                w.f32s(&[s.cam_angle_deg, s.volume]);
                w.u32(u32::from(s.video as u8));
                tag::SET_FLIGHT_SETTINGS
            }
            Command::DefineMesh { mesh, span } => {
                w.u64(*mesh);
                w.u64(span.start);
                w.u32(span.len);
                tag::DEFINE_MESH
            }
            Command::ForgetMesh { mesh } => {
                w.u64(*mesh);
                tag::FORGET_MESH
            }
            Command::PlaceBody {
                body,
                mesh,
                pos_cm,
                rot_xyzw,
            } => {
                w.u64(*body);
                w.u64(*mesh);
                w.f32s(pos_cm);
                w.f32s(rot_xyzw);
                tag::PLACE_BODY
            }
            Command::RemoveBody { body } => {
                w.u64(*body);
                tag::REMOVE_BODY
            }
            Command::ClearBodies => tag::CLEAR_BODIES,
            Command::Shutdown => tag::SHUTDOWN,
        };
        let mut raw = RawCommand {
            tag: t,
            len: w.0.len() as u32,
            bytes: [0; PAYLOAD_LEN],
        };
        raw.bytes[..w.0.len()].copy_from_slice(&w.0);
        Ok(raw)
    }

    pub fn decode(raw: &RawCommand) -> Result<Command, DecodeError> {
        let len = raw.len as usize;
        if len > PAYLOAD_LEN {
            return Err(DecodeError::BadLength);
        }
        let payload = &raw.bytes[..len];
        let mut r = Reader(payload);
        let c = match raw.tag {
            tag::LOAD_CURRENT => Command::LoadDrone(DroneSource::Current),
            tag::LOAD_USER | tag::LOAD_PRESET => {
                if len > MAX_NAME_LEN {
                    return Err(DecodeError::BadLength);
                }
                let name = std::str::from_utf8(payload)
                    .map_err(|_| DecodeError::BadUtf8)?
                    .to_owned();
                r = Reader(&[]);
                Command::LoadDrone(if raw.tag == tag::LOAD_USER {
                    DroneSource::User(name)
                } else {
                    DroneSource::Preset(name)
                })
            }
            tag::PLACE => {
                let pos_cm = r.f32s::<3>()?;
                let [yaw_deg] = r.f32s::<1>()?;
                Command::Place { pos_cm, yaw_deg }
            }
            tag::SET_PAUSED => match r.u32()? {
                0 => Command::SetPaused(false),
                1 => Command::SetPaused(true),
                _ => return Err(DecodeError::BadValue),
            },
            tag::ADD_SHAPE => {
                let id = r.u32()?;
                let kind = match r.u32()? {
                    tag::SHAPE_BOX => ShapeKind::Box {
                        half_cm: r.f32s::<3>()?,
                    },
                    _ => return Err(DecodeError::BadValue),
                };
                let pos_cm = r.f32s::<3>()?;
                let rot_xyzw = r.f32s::<4>()?;
                let material = r.u16()?;
                Command::AddShape(ShapeDesc {
                    id,
                    kind,
                    pos_cm,
                    rot_xyzw,
                    material,
                })
            }
            tag::REMOVE_SHAPE => Command::RemoveShape { id: r.u32()? },
            tag::DEFINE_MESH => {
                let mesh = r.u64()?;
                let start = r.u64()?;
                let len = r.u32()?;
                Command::DefineMesh {
                    mesh,
                    span: crate::geometry::PoolSpan { start, len },
                }
            }
            tag::FORGET_MESH => Command::ForgetMesh { mesh: r.u64()? },
            tag::PLACE_BODY => Command::PlaceBody {
                body: r.u64()?,
                mesh: r.u64()?,
                pos_cm: r.f32s::<3>()?,
                rot_xyzw: r.f32s::<4>()?,
            },
            tag::REMOVE_BODY => Command::RemoveBody { body: r.u64()? },
            tag::CLEAR_BODIES => Command::ClearBodies,
            tag::RAW_AXES => Command::RawAxes(r.f32s::<8>()?),
            tag::RELEASE_AXES => Command::ReleaseAxes,
            tag::PLAY_TRACK => Command::PlayTrack,
            tag::SET_RATES => {
                let kind = u8::try_from(r.u32()?)
                    .ok()
                    .filter(|k| *k < RATES_TYPES)
                    .ok_or(DecodeError::BadValue)?;
                let axes = [r.f32s::<3>()?, r.f32s::<3>()?, r.f32s::<3>()?];
                let [throttle_mid, throttle_expo, throttle_hover] = r.f32s::<3>()?;
                Command::SetRates(FlightRates {
                    kind,
                    axes,
                    throttle_mid,
                    throttle_expo,
                    throttle_hover,
                })
            }
            tag::SET_FLIGHT_SETTINGS => {
                let damage = u8::try_from(r.u32()?)
                    .ok()
                    .filter(|d| *d < DAMAGE_LEVELS)
                    .ok_or(DecodeError::BadValue)?;
                let infinite_battery = match r.u32()? {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError::BadValue),
                };
                let [cam_angle_deg, volume] = r.f32s::<2>()?;
                let video = u8::try_from(r.u32()?)
                    .ok()
                    .and_then(VideoSystem::from_u8)
                    .ok_or(DecodeError::BadValue)?;
                Command::SetFlightSettings(FlightSettings {
                    damage,
                    infinite_battery,
                    cam_angle_deg,
                    volume,
                    video,
                })
            }
            tag::SHUTDOWN => Command::Shutdown,
            other => return Err(DecodeError::UnknownTag(other)),
        };
        r.end()?;
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rates() -> FlightRates {
        FlightRates {
            kind: 1,
            axes: [
                [190.0, 630.0, 0.31],
                [191.0, 631.0, 0.32],
                [400.0, 900.0, 0.5],
            ],
            throttle_mid: 0.45,
            throttle_expo: 0.2,
            throttle_hover: 0.5,
        }
    }

    fn all_commands() -> Vec<Command> {
        vec![
            Command::SetRates(rates()),
            Command::SetFlightSettings(FlightSettings {
                damage: 3,
                infinite_battery: true,
                cam_angle_deg: 32.5,
                volume: 0.6,
                video: VideoSystem::Analog,
            }),
            Command::LoadDrone(DroneSource::Current),
            Command::LoadDrone(DroneSource::User("NeoH2HCustom".into())),
            Command::LoadDrone(DroneSource::Preset("air65".into())),
            Command::Place {
                pos_cm: [1.5, -2.0, 300.25],
                yaw_deg: -90.0,
            },
            Command::SetPaused(true),
            Command::SetPaused(false),
            Command::AddShape(ShapeDesc {
                id: 7,
                kind: ShapeKind::Box {
                    half_cm: [10000.0, 10000.0, 50.0],
                },
                pos_cm: [0.0, 0.0, -50.0],
                rot_xyzw: [0.0, 0.0, 0.38268343, 0.9238795],
                material: 3,
            }),
            Command::RemoveShape { id: 7 },
            Command::RawAxes([0.1, -1.0, 1.0, 0.5, 0.0, 0.0, 0.0, 0.0]),
            Command::ReleaseAxes,
            Command::PlayTrack,
            Command::Shutdown,
        ]
    }

    #[test]
    fn command_round_trip() {
        for c in all_commands() {
            let raw = c.encode().unwrap();
            assert_eq!(Command::decode(&raw).unwrap(), c);
        }
    }

    #[test]
    fn body_commands_round_trip() {
        let span = crate::geometry::PoolSpan {
            start: (1 << 40) + 3,
            len: 123_456,
        };
        for c in [
            Command::DefineMesh {
                mesh: u64::MAX - 1,
                span,
            },
            Command::ForgetMesh { mesh: 42 },
            Command::PlaceBody {
                body: 1 << 63,
                mesh: 7,
                pos_cm: [1.5, -2.0, 300.25],
                rot_xyzw: [0.0, 0.0, 0.6, 0.8],
            },
            Command::RemoveBody { body: 9 },
            Command::ClearBodies,
        ] {
            assert_eq!(Command::decode(&c.encode().unwrap()).unwrap(), c);
        }
    }

    #[test]
    fn utf8_drone_name_round_trip() {
        let c = Command::LoadDrone(DroneSource::User("Flywoo LR 4 - Lipo 1300mAh é".into()));
        assert_eq!(Command::decode(&c.encode().unwrap()).unwrap(), c);
    }

    #[test]
    fn too_long_name_rejected() {
        let c = Command::LoadDrone(DroneSource::User("x".repeat(481)));
        assert_eq!(c.encode().unwrap_err(), EncodeError::TooLong);
        let c = Command::LoadDrone(DroneSource::User("x".repeat(480)));
        assert!(c.encode().is_ok());
    }

    #[test]
    fn unknown_rates_type_rejected() {
        let mut raw = Command::SetRates(rates()).encode().unwrap();
        raw.bytes[0] = 5;
        assert_eq!(Command::decode(&raw).unwrap_err(), DecodeError::BadValue);
    }

    #[test]
    fn damage_beyond_high_rejected() {
        let s = FlightSettings {
            damage: 2,
            infinite_battery: false,
            cam_angle_deg: 25.0,
            volume: 1.0,
            video: VideoSystem::Digital,
        };
        let mut raw = Command::SetFlightSettings(s).encode().unwrap();
        raw.bytes[0] = DAMAGE_LEVELS;
        assert_eq!(Command::decode(&raw).unwrap_err(), DecodeError::BadValue);
    }

    #[test]
    fn video_system_beyond_digital_rejected() {
        let s = FlightSettings {
            damage: 0,
            infinite_battery: false,
            cam_angle_deg: 25.0,
            volume: 1.0,
            video: VideoSystem::Digital,
        };
        let mut raw = Command::SetFlightSettings(s).encode().unwrap();
        // damage, battery, angle, volume, then the video system
        raw.bytes[16] = 2;
        assert_eq!(Command::decode(&raw).unwrap_err(), DecodeError::BadValue);
    }

    #[test]
    fn unknown_tag_rejected() {
        let raw = RawCommand {
            tag: 999,
            len: 0,
            bytes: [0; 504],
        };
        assert_eq!(
            Command::decode(&raw).unwrap_err(),
            DecodeError::UnknownTag(999)
        );
    }

    #[test]
    fn inconsistent_length_rejected() {
        let mut raw = Command::RemoveShape { id: 1 }.encode().unwrap();
        raw.len = 505;
        assert!(Command::decode(&raw).is_err());
    }
}
