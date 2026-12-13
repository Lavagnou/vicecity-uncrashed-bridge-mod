// SPDX-License-Identifier: GPL-3.0-or-later
//! The player's drone (`BP_FPVDrone_Pawn_C`): placement, state, raw inputs.

use crate::ue::call::TArrayRaw;
use crate::ue::{UObjectPtr, Ue, mem};
use crate::world::method;
use ucb_proto::DroneState;

pub const DRONE_CLASS: &str = "BP_FPVDrone_Pawn_C";
/// Virtual axes of `AC_InputsComponent`, in the order of `raw_axes[0..4]`.
const AXES: [&str; 4] = ["Throttle", "Roll", "Pitch", "Yaw"];

/// `FRotator` (degrees: pitch, yaw, roll) → XYZW quaternion, like `FRotator::Quaternion`.
pub fn rotator_to_quat(pitch: f32, yaw: f32, roll: f32) -> [f32; 4] {
    let h = std::f32::consts::PI / 360.0;
    let (sp, cp) = (pitch * h).sin_cos();
    let (sy, cy) = (yaw * h).sin_cos();
    let (sr, cr) = (roll * h).sin_cos();
    [
        cr * sp * sy - sr * cp * cy,
        -cr * sp * cy - sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
        cr * cp * cy + sr * sp * sy,
    ]
}

/// Uncrashed's virtual buttons the mod drives (`AC_InputsComponent` properties) and the raw
/// axis carrying each: arm, turtle flip, reset, respawn point.
pub const BUTTONS: [(&str, usize); 4] = [
    ("Arm", 4),
    ("TurtleMode", 5),
    ("Reset", 6),
    ("SaveLocation", 7),
];

/// Ticks in a row for which the drone has been ready to fly (kept by the session's tick).
pub static READY_TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The Arm button is held once the drone has been ready this long (half a second at 60 ticks a
/// second): pressed while a build was still being set up, it left the drone frozen.
const ARM_HOLD_AFTER_TICKS: u32 = 30;

/// The drone in flight and the objects the bridge uses.
pub struct Drone {
    pub pawn: UObjectPtr,
    class: UObjectPtr,
    camera: Option<UObjectPtr>,
    betaflight: Option<UObjectPtr>,
    axes: [Option<UObjectPtr>; 4],
    /// Uncrashed's virtual buttons the mod drives, in the order of [`BUTTONS`].
    buttons: [Option<UObjectPtr>; 4],
    /// `AC_InputsComponent` and the controller that owns it.
    inputs: Option<UObjectPtr>,
    controller: Option<UObjectPtr>,
}

/// The controller's calibration (`CalibStickMin`, `CalibStickMax`, `Center_Pos`), kept while the
/// mod's own controls fly, to be given back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Calibration(Vec<(&'static str, Vec<f32>)>);

/// How Uncrashed had bound one of the driven buttons: device button or axis (-1: none), the
/// range of an axis read as a button, inversion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonBinding {
    pub button: i32,
    pub axis: i32,
    pub range: (f32, f32),
    pub inverted: bool,
}

impl ButtonBinding {
    /// The `UVirtualButton` initializer that binds it again: function, device number parameter
    /// and that number.
    #[must_use]
    pub fn initializer(&self) -> (&'static str, &'static str, i32) {
        if self.axis >= 0 {
            ("InitializeFromAxis", "InAxisID", self.axis)
        } else {
            ("InitializeFromButton", "InButtonID", self.button)
        }
    }

    /// Read from a device button or axis.
    #[must_use]
    pub fn bound(&self) -> bool {
        self.button >= 0 || self.axis >= 0
    }
}

/// Uncrashed's own bindings of the driven axes (device axis, inverted) and buttons, read before
/// the mod's controls take over and given back exactly as they were.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bindings {
    pub axes: [Option<(i32, bool)>; 4],
    pub buttons: [Option<ButtonBinding>; 4],
}

impl Bindings {
    /// Takes in the bindings to a device Uncrashed made since: a radio plugged in or seen after
    /// the mod's controls took over is the one to give back. Unbound ones never replace bound.
    pub fn update(&mut self, newer: &Bindings) {
        for (a, n) in self.axes.iter_mut().zip(&newer.axes) {
            if let Some(n) = n.filter(|(id, _)| *id >= 0) {
                *a = Some(n);
            }
        }
        for (b, n) in self.buttons.iter_mut().zip(&newer.buttons) {
            if let Some(n) = n.as_ref().filter(|n| n.bound()) {
                *b = Some(*n);
            }
        }
    }

    /// The bindings to a device only: the ones worth putting back.
    #[must_use]
    pub fn bound(&self) -> Bindings {
        Bindings {
            axes: self.axes.map(|a| a.filter(|(id, _)| *id >= 0)),
            buttons: self.buttons.map(|b| b.filter(ButtonBinding::bound)),
        }
    }
}

/// What the mod sets aside while its own controls fly, to give it back afterwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetAside {
    pub calibration: Calibration,
    pub bindings: Bindings,
}

/// Identity calibration: the mod sends calibrated values.
#[must_use]
pub fn neutral(name: &str, len: usize) -> Vec<f32> {
    match name {
        "CalibStickMin" => vec![-1.0; len],
        "CalibStickMax" => vec![1.0; len],
        _ => vec![0.0; len],
    }
}

const CALIBRATION: [&str; 3] = ["CalibStickMin", "CalibStickMax", "Center_Pos"];

fn object_prop(ue: &Ue, obj: UObjectPtr, name: &str) -> Option<UObjectPtr> {
    let off = ue.property_offset(ue.class_of(obj)?, name)?;
    mem::ptr(obj.0 + off).map(UObjectPtr)
}

impl Drone {
    /// The player's drone in `world`, if it exists.
    pub fn find(ue: &Ue, world: UObjectPtr) -> Option<Drone> {
        let class = ue.find_class(DRONE_CLASS)?;
        let pawn = ue
            .all_of(class)
            .into_iter()
            .find(|&p| ue.outer_of(p).and_then(|level| ue.outer_of(level)) == Some(world))?;
        // the inputs come from the controller that owns the drone
        let inputs = object_prop(ue, pawn, "Controller")
            .and_then(|c| object_prop(ue, c, "AC_InputsComponent"));
        let axes = AXES.map(|a| inputs.and_then(|i| object_prop(ue, i, a)));
        let buttons = BUTTONS.map(|(name, _)| inputs.and_then(|i| object_prop(ue, i, name)));
        if inputs.is_none() {
            crate::log!("controller inputs not found");
        }
        Some(Drone {
            pawn,
            class,
            camera: object_prop(ue, pawn, "CameraFPV"),
            betaflight: object_prop(ue, pawn, "betaflight"),
            axes,
            buttons,
            inputs,
            controller: object_prop(ue, pawn, "Controller"),
        })
    }

    /// Do the drone and its components still exist (alive for Unreal, same class)?
    pub fn alive(&self, ue: &Ue) -> bool {
        ue.is_live(self.pawn)
            && ue.class_of(self.pawn) == Some(self.class)
            && [self.camera, self.betaflight, self.buttons[0]]
                .iter()
                .chain(&self.axes)
                .flatten()
                .all(|&c| ue.is_live(c))
    }

    /// `ADronePawn::SafeTeleport`, snapped to the ground.
    pub fn place(&self, ue: &Ue, pos_cm: [f32; 3], yaw_deg: f32) -> bool {
        method(ue, self.pawn, "SafeTeleport", |c| {
            c.set("Target", pos_cm)
                .set("DestRotation", [0.0f32, yaw_deg, 0.0])
                .set("bSnapToGround", true);
        })
        .and_then(|c| c.get::<bool>("bTeleported"))
        .unwrap_or(false)
    }

    fn vec3(&self, ue: &Ue, obj: UObjectPtr, func: &str) -> [f32; 3] {
        method(ue, obj, func, |_| {})
            .and_then(|c| c.get::<[f32; 3]>("ReturnValue"))
            .unwrap_or_default()
    }

    fn quat(&self, ue: &Ue, obj: UObjectPtr, func: &str) -> [f32; 4] {
        let [p, y, r] = self.vec3(ue, obj, func);
        rotator_to_quat(p, y, r)
    }

    /// The state published to the client (`step` and `sim_time_s` kept by the session).
    pub fn read_state(&self, ue: &Ue) -> DroneState {
        let mut s = DroneState {
            pos_cm: self.vec3(ue, self.pawn, "K2_GetActorLocation"),
            rot_xyzw: self.quat(ue, self.pawn, "K2_GetActorRotation"),
            vel_cm_s: self.vec3(ue, self.pawn, "GetVelocity"),
            ..DroneState::default()
        };
        if let Some(cam) = self.camera {
            s.cam_pos_cm = self.vec3(ue, cam, "K2_GetComponentLocation");
            s.cam_rot_xyzw = self.quat(ue, cam, "K2_GetComponentRotation");
            s.cam_hfov_deg = ue
                .class_of(cam)
                .and_then(|c| ue.property_offset(c, "FieldOfView"))
                .and_then(|o| mem::read::<f32>(cam.0 + o))
                .unwrap_or(0.0);
        }
        for (i, axis) in self.axes.iter().enumerate() {
            if let Some(a) = axis {
                s.raw_axes[i] = method(ue, *a, "GetValue", |_| {})
                    .and_then(|c| c.get::<f32>("ReturnValue"))
                    .unwrap_or(0.0);
            }
        }
        // Arm button seen as an axis: -1 released, +1 pressed (`IsDown` does not see the injection)
        if let Some(arm) = self.buttons[0] {
            s.raw_axes[4] = method(ue, arm, "GetValueAsAxis", |_| {})
                .and_then(|c| c.get::<f32>("ReturnValue"))
                .unwrap_or(0.0);
        }
        if let Some(bf) = self.betaflight {
            let armed =
                method(ue, bf, "IsArmed", |_| {}).and_then(|c| c.get::<bool>("ReturnValue"));
            s.armed = u8::from(armed == Some(true));
        }
        let damage = ue
            .property_offset(self.class, "PropsDamage")
            .and_then(|o| mem::read::<TArrayRaw>(self.pawn.0 + o))
            .filter(|a| (0..=16).contains(&a.num))
            .and_then(|a| mem::bytes(a.data, a.num as usize * 4));
        s.crashed = u8::from(damage.is_some_and(|b| {
            b.as_chunks::<4>()
                .0
                .iter()
                .any(|&f| f32::from_le_bytes(f) > 0.0)
        }));
        s
    }

    /// Injects the raw axes (replay): `UpdateValue` on the four axes, `Arm` button pressed if
    /// `axes[4] > 0` (midpoint of [-1, 1], like the published `raw_axes[4]`).
    pub fn set_raw_axes(&self, ue: &Ue, axes: &[f32; 8]) {
        for (i, axis) in self.axes.iter().enumerate() {
            if let Some(a) = axis {
                method(ue, *a, "UpdateValue", |c| {
                    c.set("InValue", axes[i]);
                });
            }
        }
        // `arm = hold` in ucb-tune.txt. Seen in flight in GTA and reproduced in the
        // bench: a drone that Uncrashed has armed while its Arm button is not held (a build
        // loaded through the drone menu comes out armed; so does a drone whose player put the
        // arm switch down in flight, because releasing the button does not disarm) sooner or
        // later turns at 3000 deg/s on yaw and climbs at 20 m/s with every stick at rest; holding
        // the button ends it within a second and the drone flies as it should. So the button is
        // held for as long as the mod flies a drone that is ready.
        let hold = crate::tune::get().arm_hold;
        let ready = READY_TICKS.load(std::sync::atomic::Ordering::Relaxed) >= ARM_HOLD_AFTER_TICKS;
        for (n, (button, (_, i))) in self.buttons.into_iter().zip(BUTTONS).enumerate() {
            if let Some(b) = button {
                let pressed = if n == 0 && hold { ready } else { axes[i] > 0.0 };
                method(ue, b, "UpdateValueFromButton", |c| {
                    c.set("InValue", pressed);
                });
            }
        }
    }

    /// The four axes' values as Uncrashed holds them now (`UVirtualAxis::GetValue`).
    pub fn axis_values(&self, ue: &Ue) -> [Option<f32>; 4] {
        std::array::from_fn(|i| {
            self.axes[i].and_then(|a| {
                method(ue, a, "GetValue", |_| {}).and_then(|c| c.get::<f32>("ReturnValue"))
            })
        })
    }

    /// What reaches the flight model, read back (diagnostics): the four virtual axes, the four
    /// driven buttons as axes, the drone's `RawInputs` (throttle, roll, pitch, yaw); NaN unread.
    pub fn input_probe(&self, ue: &Ue) -> [f32; crate::session::PROBED.len()] {
        let mut v = [f32::NAN; crate::session::PROBED.len()];
        for (i, a) in self.axes.iter().enumerate() {
            if let Some(x) = a.and_then(|a| {
                method(ue, a, "GetValue", |_| {}).and_then(|c| c.get::<f32>("ReturnValue"))
            }) {
                v[i] = x;
            }
        }
        for (i, b) in self.buttons.iter().enumerate() {
            if let Some(x) = b.and_then(|b| {
                method(ue, b, "GetValueAsAxis", |_| {}).and_then(|c| c.get::<f32>("ReturnValue"))
            }) {
                v[4 + i] = x;
            }
        }
        if let Some(raw) = ue
            .property_offset(self.class, "RawInputs")
            .and_then(|o| mem::read::<[f32; 4]>(self.pawn.0 + o))
        {
            v[8..12].copy_from_slice(&raw);
        }
        // the buttons as Uncrashed itself reads them
        for (i, b) in self.buttons.iter().enumerate() {
            if let Some(down) = b.and_then(|b| {
                method(ue, b, "IsDown", |_| {}).and_then(|c| c.get::<bool>("ReturnValue"))
            }) {
                v[12 + i] = f32::from(u8::from(down));
            }
        }
        v
    }

    /// The devices' axis and button numbers Uncrashed reads into the driven axes and buttons
    /// (-1: none), for the log.
    pub fn bindings(&self, ue: &Ue) -> String {
        let id = |o: &Option<UObjectPtr>, f: &str| {
            o.and_then(|o| method(ue, o, f, |_| {}).and_then(|c| c.get::<i32>("ReturnValue")))
                .map_or("?".to_owned(), |i| i.to_string())
        };
        let axes: Vec<String> = self.axes.iter().map(|a| id(a, "GetAxisID")).collect();
        let buttons: Vec<String> = self
            .buttons
            .iter()
            .map(|b| format!("{}/{}", id(b, "GetButtonID"), id(b, "GetAxisID")))
            .collect();
        format!("axes {axes:?}, buttons (button/axis) {buttons:?}")
    }

    /// Members of the virtual axis and button classes (diagnostics, once).
    pub fn describe_input_classes(&self, ue: &Ue) -> Vec<String> {
        let mut out = Vec::new();
        for o in [self.axes[0], self.buttons[0]].into_iter().flatten() {
            let mut k = ue.class_of(o);
            for _ in 0..3 {
                let Some(class) = k else { break };
                let (f, p) = ue.member_names(class);
                out.push(format!(
                    "{}: functions {f:?}; properties {p:?}",
                    ue.name_of(class).unwrap_or_default()
                ));
                k = ue.super_of(class);
            }
        }
        out
    }

    /// The controller owning the drone's inputs.
    #[must_use]
    pub fn controller(&self) -> Option<UObjectPtr> {
        self.controller
    }

    /// Is one of the axes the mod drives bound to a device by Uncrashed?
    pub fn device_bound(&self, ue: &Ue) -> bool {
        self.axes.iter().flatten().any(|&a| {
            method(ue, a, "GetAxisID", |_| {})
                .and_then(|c| c.get::<i32>("ReturnValue"))
                .is_some_and(|id| id >= 0)
        })
    }

    /// The mod's controls fly: Uncrashed's own device bindings of the four axes are cleared and
    /// its calibration made neutral, in memory for this session only: never saved, the bridge
    /// refuses Uncrashed any write to the player's files (`save_guard`; Uncrashed saves a
    /// device's bindings as they stand when it sees it again). The arm, turtle, reset and
    /// respawn-point buttons keep their device bindings (the mod writes them every tick all the
    /// same): unbound, the drone armed by itself with the arm switch off, then shook until the
    /// switch was on. Returns what to give back.
    pub fn take_inputs(&self, ue: &Ue) -> SetAside {
        let bindings = self.read_bindings(ue);
        for a in self.axes.iter().flatten() {
            method(ue, *a, "Initialize", |c| {
                c.set("InAxisID", -1i32).set("InInverted", false);
            });
        }
        if let Some(i) = self.inputs {
            method(ue, i, "RebuildHelpers", |_| {});
        }
        let mut saved = Vec::new();
        if let Some(c) = self.controller {
            for name in CALIBRATION {
                if let Some(v) = float_array(ue, c, name) {
                    set_float_array(ue, c, name, &neutral(name, v.len()));
                    saved.push((name, v));
                }
            }
        }
        SetAside {
            calibration: Calibration(saved),
            bindings,
        }
    }

    /// Uncrashed reads the devices again with its own settings and calibration: its bindings
    /// are put back as they were before the mod's controls took over (`BindAxes` alone leaves
    /// the axes unbound).
    pub fn give_back_inputs(&self, ue: &Ue, saved: &SetAside) {
        if let Some(c) = self.controller {
            for (name, v) in &saved.calibration.0 {
                set_float_array(ue, c, name, v);
            }
        }
        if let Some(i) = self.inputs {
            method(ue, i, "BindAxes", |_| {});
            method(ue, i, "BindButtons", |_| {});
        }
        // only bindings to a device: putting back "unbound" unbinds the arm switch, and the
        // next flight armed by itself and shook
        self.restore_bindings(ue, &saved.bindings.bound());
        if let Some(i) = self.inputs {
            method(ue, i, "RebuildHelpers", |_| {});
        }
    }

    /// The driven axes' and buttons' bindings as Uncrashed holds them now.
    pub fn read_bindings(&self, ue: &Ue) -> Bindings {
        let int = |o: UObjectPtr, f: &str| {
            method(ue, o, f, |_| {}).and_then(|c| c.get::<i32>("ReturnValue"))
        };
        let inverted = |o: UObjectPtr| {
            method(ue, o, "GetInverted", |_| {})
                .and_then(|c| c.get::<bool>("ReturnValue"))
                .unwrap_or(false)
        };
        Bindings {
            axes: self
                .axes
                .map(|a| a.and_then(|a| Some((int(a, "GetAxisID")?, inverted(a))))),
            buttons: self.buttons.map(|b| {
                let b = b?;
                let range = method(ue, b, "GetRange", |_| {})
                    .and_then(|c| Some((c.get::<f32>("OutMin")?, c.get::<f32>("OutMax")?)))
                    .unwrap_or((-0.5, 0.5));
                Some(ButtonBinding {
                    button: int(b, "GetButtonID")?,
                    axis: int(b, "GetAxisID").unwrap_or(-1),
                    range,
                    inverted: inverted(b),
                })
            }),
        }
    }

    /// Binds the driven axes and buttons as `bindings` says.
    fn restore_bindings(&self, ue: &Ue, bindings: &Bindings) {
        for (a, bound) in self.axes.iter().zip(&bindings.axes) {
            if let (Some(a), Some((id, inv))) = (a, bound) {
                method(ue, *a, "Initialize", |c| {
                    c.set("InAxisID", *id).set("InInverted", *inv);
                });
            }
        }
        for (b, bound) in self.buttons.iter().zip(&bindings.buttons) {
            if let (Some(b), Some(bound)) = (b, bound) {
                let (func, param, id) = bound.initializer();
                method(ue, *b, func, |c| {
                    c.set(param, id)
                        .set("InRangeMin", bound.range.0)
                        .set("InRangeMax", bound.range.1)
                        .set("InInverted", bound.inverted);
                });
            }
        }
    }
}

/// A `TArray<float>` property of `obj`.
fn float_array(ue: &Ue, obj: UObjectPtr, name: &str) -> Option<Vec<f32>> {
    let at = obj.0 + ue.property_offset(ue.class_of(obj)?, name)?;
    let data = mem::ptr(at)?;
    let n = mem::read::<i32>(at + 8)?.clamp(0, 16) as usize;
    (0..n).map(|i| mem::read::<f32>(data + 4 * i)).collect()
}

/// Writes `values` into a `TArray<float>` property of `obj`, element by element (never more
/// than it holds).
fn set_float_array(ue: &Ue, obj: UObjectPtr, name: &str, values: &[f32]) {
    let Some(at) = ue
        .class_of(obj)
        .and_then(|k| ue.property_offset(k, name))
        .map(|o| obj.0 + o)
    else {
        return;
    };
    let (Some(data), Some(n)) = (mem::ptr(at), mem::read::<i32>(at + 8)) else {
        return;
    };
    for (i, v) in values.iter().enumerate().take(n.clamp(0, 16) as usize) {
        // SAFETY: element `i` of a live array of `n` floats.
        unsafe { ((data + 4 * i) as *mut f32).write_unaligned(*v) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destroyed_drone_is_no_longer_alive() {
        use crate::ue::fake::Fake;
        use crate::ue::layout::{BUILD_26145167, UE427};
        let mut f = Fake::new();
        let meta = f.object("Class", 0, 0);
        let package = f.object("/Game/Drone", 0, 0);
        let class = f.object(DRONE_CLASS, meta, package);
        let world = f.object("Hangar", 0, 0);
        let level = f.object("PersistentLevel", 0, world);
        let pawn = f.object("BP_FPVDrone_Pawn_C_0", class, level);
        let arr = f.object_array(&[meta, package, class, world, level, pawn]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        let d = Drone::find(&ue, UObjectPtr(world)).expect("drone found");
        assert!(d.alive(&ue));
        // destroyed by Uncrashed (respawn): the class stays in memory, the slot is flagged
        let chunk = mem::ptr(mem::ptr(arr + UE427.objarray_objects).unwrap()).unwrap();
        f.put::<i32>(
            chunk + 5 * UE427.item_size + UE427.item_flags,
            crate::ue::reflect::PENDING_KILL,
        );
        assert!(!d.alive(&ue));
    }

    #[test]
    fn neutral_calibration() {
        assert_eq!(neutral("CalibStickMin", 4), [-1.0; 4]);
        assert_eq!(neutral("CalibStickMax", 2), [1.0; 2]);
        assert_eq!(neutral("Center_Pos", 3), [0.0; 3]);
    }

    #[test]
    fn buttons_bound_again_the_way_uncrashed_had_them() {
        let b = |button, axis| ButtonBinding {
            button,
            axis,
            range: (-1.0, 1.0),
            inverted: false,
        };
        assert_eq!(
            b(3, -1).initializer(),
            ("InitializeFromButton", "InButtonID", 3)
        );
        // a switch read as an axis
        assert_eq!(
            b(-1, 5).initializer(),
            ("InitializeFromAxis", "InAxisID", 5)
        );
        // unbound: stays unbound
        assert_eq!(
            b(-1, -1).initializer(),
            ("InitializeFromButton", "InButtonID", -1)
        );
    }

    fn binding(button: i32, axis: i32) -> ButtonBinding {
        ButtonBinding {
            button,
            axis,
            range: (0.5, 1.0),
            inverted: false,
        }
    }

    /// No device bound when the mod's controls took over, the radio bound by Uncrashed during
    /// the flight: the radio's bindings are the ones to give back (giving back the empty ones
    /// unbound the arm switch, and the next flight armed by itself and shook).
    #[test]
    fn bindings_seen_later_replace_unbound_ones() {
        let unbound = Bindings {
            axes: [Some((-1, false)); 4],
            buttons: [Some(binding(-1, -1)); 4],
        };
        let radio = Bindings {
            axes: [
                Some((0, false)),
                Some((1, true)),
                Some((2, false)),
                Some((3, false)),
            ],
            buttons: [
                Some(binding(4, -1)),
                Some(binding(-1, 6)),
                Some(binding(-1, -1)),
                None,
            ],
        };
        let mut saved = unbound.clone();
        saved.update(&radio);
        assert_eq!(saved.axes, radio.axes);
        assert_eq!(
            saved.buttons,
            [
                Some(binding(4, -1)),
                Some(binding(-1, 6)),
                Some(binding(-1, -1)),
                Some(binding(-1, -1))
            ]
        );
        // bound ones are kept when the newer reading has nothing there
        let mut kept = radio.clone();
        kept.update(&unbound);
        assert_eq!(kept, radio);
    }

    /// Only bindings to a device are put back: an unbound one is left as Uncrashed's own
    /// BindAxes / BindButtons set it.
    #[test]
    fn unbound_bindings_are_not_put_back() {
        let b = Bindings {
            axes: [Some((-1, false)), Some((1, true)), None, Some((-1, true))],
            buttons: [
                Some(binding(-1, -1)),
                Some(binding(2, -1)),
                Some(binding(-1, 7)),
                None,
            ],
        };
        assert_eq!(
            b.bound(),
            Bindings {
                axes: [None, Some((1, true)), None, None],
                buttons: [None, Some(binding(2, -1)), Some(binding(-1, 7)), None],
            }
        );
    }

    #[test]
    fn rotator_to_quaternion() {
        let q = rotator_to_quat(0., 90., 0.);
        let expected = [
            0.,
            0.,
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
        ];
        for i in 0..4 {
            assert!((q[i] - expected[i]).abs() < 1e-6, "{q:?}");
        }
        assert_eq!(rotator_to_quat(0., 0., 0.), [0., 0., 0., 1.]);
    }
}
