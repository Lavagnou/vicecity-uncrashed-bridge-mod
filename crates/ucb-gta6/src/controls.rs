// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's flight controls: which device flies, and how its sticks and switches map to the
//! drone's throttle, roll, pitch, yaw, arm, turtle flip and reset. Taken from the player's
//! Uncrashed settings for that device on first use (read only), then the mod's own.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::binding::{self, Binding, PadSnapshot};

/// The four sticks, in the order of the bridge's raw axes.
pub const STICKS: [&str; 4] = ["Throttle", "Roll", "Pitch", "Yaw"];
/// Time within which a second reset press brings the drone back to its starting point.
pub const DOUBLE_RESET_MS: u64 = 3000;

/// One flight axis: the device axis it reads, inverted or not, and its calibration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AxisMap {
    pub index: Option<u8>,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "minus_one")]
    pub min: f32,
    #[serde(default)]
    pub center: f32,
    #[serde(default = "plus_one")]
    pub max: f32,
}

fn minus_one() -> f32 {
    -1.0
}
fn plus_one() -> f32 {
    1.0
}

impl AxisMap {
    #[must_use]
    pub fn on(index: u8, invert: bool) -> AxisMap {
        AxisMap {
            index: Some(index),
            invert,
            min: -1.0,
            center: 0.0,
            max: 1.0,
        }
    }
}

/// The mapping of one device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceControls {
    /// Stick mode, 1 to 4, as in Uncrashed.
    pub mode: u8,
    /// Throttle, roll, pitch, yaw.
    pub axes: [AxisMap; 4],
    #[serde(default)]
    pub arm: Option<Binding>,
    #[serde(default)]
    pub turtle: Option<Binding>,
    #[serde(default)]
    pub reset: Option<Binding>,
    /// Uncrashed's "save location" button: the drone's respawn point.
    #[serde(default)]
    pub save_location: Option<Binding>,
}

/// The device flying in FPV mode and the mapping of each device used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Controls {
    /// `None`: Uncrashed reads the devices itself, with its own settings.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceControls>,
}

impl Controls {
    /// The mapping of the device flying, if one is chosen and mapped.
    #[must_use]
    pub fn active(&self) -> Option<(&str, &DeviceControls)> {
        let d = self.device.as_deref()?;
        self.devices.get(d).map(|c| (d, c))
    }

    /// Chooses the device flying. A device used for the first time gets its mapping from
    /// `import` (Uncrashed's settings), else mode 2's. Returns `true` if a mapping was added.
    pub fn choose(
        &mut self,
        device: Option<String>,
        import: impl FnOnce(&str) -> Option<DeviceControls>,
    ) -> bool {
        self.device = device;
        let Some(d) = self.device.clone() else {
            return false;
        };
        if self.devices.contains_key(&d) {
            return false;
        }
        let c = import(&d).unwrap_or_else(|| DeviceControls::of_mode(2));
        self.devices.insert(d, c);
        true
    }
}

/// A device's mapping from its file in Uncrashed's `RC` folder (read only), matched on
/// Uncrashed's short name, case ignored.
#[must_use]
pub fn import_from(rc_dir: &std::path::Path, device: &str) -> Option<DeviceControls> {
    let wanted = rc_file_name(device).to_lowercase();
    let file = std::fs::read_dir(rc_dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().to_lowercase() == wanted)?;
    from_uncrashed(&std::fs::read(file.path()).ok()?, device)
}

/// The layout of a mode on a gamepad's two sticks (left X, left Y, right X, right Y = axes 0 to
/// 3; up is negative, so the vertical axes are inverted).
#[must_use]
pub fn mode_layout(mode: u8) -> [AxisMap; 4] {
    let (lx, ly, rx, ry) = (0, 1, 2, 3);
    // throttle, roll, pitch, yaw
    let [t, r, p, y] = match mode {
        1 => [ry, rx, ly, lx],
        3 => [ly, lx, ry, rx],
        4 => [ry, lx, ly, rx],
        _ => [ly, rx, ry, lx],
    };
    [
        AxisMap::on(t, true),
        AxisMap::on(r, false),
        AxisMap::on(p, true),
        AxisMap::on(y, false),
    ]
}

impl DeviceControls {
    #[must_use]
    pub fn of_mode(mode: u8) -> DeviceControls {
        let mode = mode.clamp(1, 4);
        DeviceControls {
            mode,
            axes: mode_layout(mode),
            arm: None,
            turtle: None,
            reset: None,
            save_location: None,
        }
    }
}

/// What a control of the Controls tab drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Throttle, roll, pitch or yaw (index in [`STICKS`]).
    Axis(usize),
    Arm,
    Turtle,
    Reset,
    /// Uncrashed's respawn-point button.
    SaveLocation,
}

impl Slot {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Slot::Axis(i) => STICKS.get(i).copied().unwrap_or("Axis"),
            Slot::Arm => "Arm",
            Slot::Turtle => "Turtle flip",
            Slot::Reset => "Reset",
            Slot::SaveLocation => "Set respawn point",
        }
    }

    /// What to do to assign it.
    #[must_use]
    pub fn gesture(self) -> &'static str {
        match self {
            Slot::Axis(0) => "Push the throttle up",
            Slot::Axis(1) => "Push the roll stick right",
            Slot::Axis(2) => "Push the pitch stick up (forward)",
            Slot::Axis(3) => "Push the yaw stick right",
            Slot::Axis(_) => "Move the stick",
            _ => "Press the button or flip the switch",
        }
    }
}

/// Assigns what the player moved (`b`) on the flying `device` to `slot`. A stick's direction
/// gives its inversion (up and right are positive); its calibration is kept.
pub fn assign(c: &mut DeviceControls, slot: Slot, b: &Binding, device: &str) -> Result<(), String> {
    let on_device = match b {
        Binding::Button { device: d, .. } | Binding::Axis { device: d, .. } => d == device,
        Binding::Key { .. } => false,
    };
    if !on_device {
        return Err(format!("use a stick, button or switch of {device}"));
    }
    match (slot, b) {
        (
            Slot::Axis(i),
            Binding::Axis {
                index, positive, ..
            },
        ) if i < 4 => {
            let m = &mut c.axes[i];
            if m.index != Some(*index) {
                *m = AxisMap::on(*index, !positive);
            } else {
                m.invert = !positive;
            }
            Ok(())
        }
        (Slot::Axis(_), _) => Err("move a stick, not a button".into()),
        (Slot::Arm, _) => {
            c.arm = Some(b.clone());
            Ok(())
        }
        (Slot::Turtle, _) => {
            c.turtle = Some(b.clone());
            Ok(())
        }
        (Slot::Reset, _) => {
            c.reset = Some(b.clone());
            Ok(())
        }
        (Slot::SaveLocation, _) => {
            c.save_location = Some(b.clone());
            Ok(())
        }
    }
}

/// Leaves `slot` unassigned.
pub fn clear(c: &mut DeviceControls, slot: Slot) {
    match slot {
        Slot::Axis(i) => {
            if let Some(m) = c.axes.get_mut(i) {
                m.index = None;
            }
        }
        Slot::Arm => c.arm = None,
        Slot::Turtle => c.turtle = None,
        Slot::Reset => c.reset = None,
        Slot::SaveLocation => c.save_location = None,
    }
}

/// Less travel than this during a calibration: the axis was not moved.
pub const CALIBRATION_TRAVEL: f32 = 0.5;

/// Calibrates the four axes from the extents each device axis reached (`extents[n]` = min,
/// max) and their rest position (`rest[n]`, sticks let go); throttle keeps no centre. Returns the
/// axes not moved enough, left as they were.
pub fn calibrate(
    c: &mut DeviceControls,
    extents: &[(f32, f32)],
    rest: &[f32],
) -> Vec<&'static str> {
    let mut still = Vec::new();
    for (i, m) in c.axes.iter_mut().enumerate() {
        let Some(n) = m.index.map(usize::from) else {
            continue;
        };
        let (Some(&(lo, hi)), Some(&at)) = (extents.get(n), rest.get(n)) else {
            still.push(STICKS[i]);
            continue;
        };
        if hi - lo < CALIBRATION_TRAVEL {
            still.push(STICKS[i]);
            continue;
        }
        m.min = lo;
        m.max = hi;
        m.center = if i == 0 { 0.0 } else { at.clamp(lo, hi) };
    }
    still
}

/// Changes the stick mode: each function takes the axis that, in the old mode, was at the stick
/// position the new mode gives it (inversion and calibration go with the axis).
pub fn set_mode(c: &mut DeviceControls, mode: u8) {
    let mode = mode.clamp(1, 4);
    let (old, new) = (mode_layout(c.mode), mode_layout(mode));
    let before = c.axes;
    for (f, slot) in c.axes.iter_mut().enumerate() {
        if let Some(g) = old.iter().position(|a| a.index == new[f].index) {
            *slot = before[g];
        }
    }
    c.mode = mode;
}

/// A calibrated axis value: −1 at `min`, 0 at `center`, 1 at `max` (throttle: linear from `min`
/// to `max`, no centre), then inverted if asked.
#[must_use]
pub fn calibrated(m: &AxisMap, raw: f32, throttle: bool) -> f32 {
    let v = if throttle {
        let span = m.max - m.min;
        if span.abs() < 1e-3 {
            raw
        } else {
            (raw - m.min) / span * 2.0 - 1.0
        }
    } else if raw >= m.center {
        let span = m.max - m.center;
        if span.abs() < 1e-3 {
            0.0
        } else {
            (raw - m.center) / span
        }
    } else {
        let span = m.center - m.min;
        if span.abs() < 1e-3 {
            0.0
        } else {
            (raw - m.center) / span
        }
    };
    let v = if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if m.invert { -v } else { v }
}

/// What the device commands at one instant.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Throttle, roll, pitch, yaw, −1 to 1.
    pub axes: [f32; 4],
    pub arm: bool,
    pub turtle: bool,
    pub reset: bool,
    pub save_location: bool,
}

impl Sample {
    /// What a device that is gone commands: throttle down, nothing else, disarmed.
    #[must_use]
    pub fn failsafe() -> Sample {
        Sample {
            axes: [-1.0, 0.0, 0.0, 0.0],
            ..Sample::default()
        }
    }
}

/// The device's commands; `None` if the device is not connected.
#[must_use]
pub fn sample(device: &str, c: &DeviceControls, pads: &[PadSnapshot]) -> Option<Sample> {
    let pad = pads.iter().find(|p| p.device == device)?;
    let mut s = Sample::default();
    for (i, m) in c.axes.iter().enumerate() {
        if let Some(raw) = m.index.and_then(|n| pad.axes.get(n as usize)) {
            s.axes[i] = calibrated(m, *raw, i == 0);
        } else if i == 0 {
            s.axes[0] = -1.0;
        }
    }
    let on = |b: &Option<Binding>| {
        b.as_ref()
            .and_then(|b| binding::active(b, std::slice::from_ref(pad), |_| false))
            .unwrap_or(false)
    };
    s.arm = on(&c.arm);
    s.turtle = on(&c.turtle);
    s.reset = on(&c.reset);
    s.save_location = on(&c.save_location);
    Some(s)
}

/// The bridge's raw axes: throttle, roll, pitch, yaw, then arm, turtle, reset and respawn point
/// (pressed: 1).
#[must_use]
pub fn raw_axes(s: &Sample, reset: bool) -> [f32; 8] {
    let b = |x: bool| if x { 1.0 } else { -1.0 };
    [
        s.axes[0],
        s.axes[1],
        s.axes[2],
        s.axes[3],
        b(s.arm),
        b(s.turtle),
        b(reset),
        b(s.save_location),
    ]
}

/// What a reset press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetAction {
    /// The drone set upright where it is (Uncrashed's reset).
    Crash,
    /// Back to the starting point (in GTA: the takeoff point).
    ToStart,
}

/// What the mod's controls sent over a second of flight: frames, frames without the device
/// (failsafe sent), and each stick's lowest and highest value.
#[derive(Debug, Default)]
pub struct InputStats {
    frames: u32,
    missing: u32,
    low: [f32; 4],
    high: [f32; 4],
    since_ms: Option<u64>,
}

impl InputStats {
    /// One frame's sample (`None`: the device was not read). Returns the line to log once a
    /// second has passed.
    pub fn add(&mut self, s: Option<&Sample>, now_ms: u64) -> Option<String> {
        let since = *self.since_ms.get_or_insert(now_ms);
        if self.frames == 0 {
            self.low = [f32::INFINITY; 4];
            self.high = [f32::NEG_INFINITY; 4];
        }
        self.frames += 1;
        match s {
            Some(s) => {
                for i in 0..4 {
                    self.low[i] = self.low[i].min(s.axes[i]);
                    self.high[i] = self.high[i].max(s.axes[i]);
                }
            }
            None => self.missing += 1,
        }
        if now_ms < since + 1000 {
            return None;
        }
        let span = |i: usize| {
            if self.low[i] <= self.high[i] {
                format!("{:+.2}..{:+.2}", self.low[i], self.high[i])
            } else {
                "-".to_owned()
            }
        };
        let line = format!(
            "{} frames, {} without the device; throttle {} roll {} pitch {} yaw {}",
            self.frames,
            self.missing,
            span(0),
            span(1),
            span(2),
            span(3)
        );
        *self = InputStats::default();
        Some(line)
    }
}

/// Reset presses, as in Uncrashed: a first press resets after a crash, a second one soon after
/// brings the drone back to its start.
#[derive(Default)]
pub struct ResetPresses {
    held: bool,
    last_ms: Option<u64>,
}

impl ResetPresses {
    /// The action of the reset control's state `down` at `now_ms`, on its press only.
    pub fn update(&mut self, down: bool, now_ms: u64) -> Option<ResetAction> {
        let pressed = down && !self.held;
        self.held = down;
        if !pressed {
            return None;
        }
        match self.last_ms {
            Some(t) if now_ms.saturating_sub(t) <= DOUBLE_RESET_MS => {
                self.last_ms = None;
                Some(ResetAction::ToStart)
            }
            _ => {
                self.last_ms = Some(now_ms);
                Some(ResetAction::Crash)
            }
        }
    }
}

/// The flying device's state turned into the bridge's inputs, frame after frame.
#[derive(Default)]
pub struct Pilot {
    presses: ResetPresses,
    /// The current reset press goes to Uncrashed (a crash reset).
    forward_reset: bool,
}

impl Pilot {
    /// The raw axes to send, and whether the drone goes back to its start this frame.
    pub fn frame(&mut self, s: &Sample, now_ms: u64) -> ([f32; 8], bool) {
        let action = self.presses.update(s.reset, now_ms);
        match action {
            Some(ResetAction::Crash) => self.forward_reset = true,
            Some(ResetAction::ToStart) => self.forward_reset = false,
            None => {}
        }
        if !s.reset {
            self.forward_reset = false;
        }
        (
            raw_axes(s, s.reset && self.forward_reset),
            action == Some(ResetAction::ToStart),
        )
    }
}

/// `RC_<device>.sav`: Uncrashed names a device's settings file after the first 17 characters
/// of its name.
#[must_use]
pub fn rc_file_name(device: &str) -> String {
    let short: String = device.chars().take(17).collect();
    format!("RC_{short}.sav")
}

/// A device's mapping from Uncrashed's settings file (GVAS, read only): axes `AxisN`
/// (1-based), arm and reset `ButtonN` or `AxisN` (a switch), inversions, mode.
#[must_use]
pub fn from_uncrashed(b: &[u8], device: &str) -> Option<DeviceControls> {
    let props = crate::uncrashed_files::gvas_properties(b)?;
    let text = |k: &str| {
        props.iter().find_map(|(n, v)| match v {
            crate::uncrashed_files::GvasValue::Str(s) if n.eq_ignore_ascii_case(k) => {
                Some(s.trim().to_string())
            }
            _ => None,
        })
    };
    let mode = props
        .iter()
        .find_map(|(n, v)| match v {
            crate::uncrashed_files::GvasValue::Int(i) if n == "ModeRC" => Some(*i),
            _ => None,
        })
        .unwrap_or(2)
        .clamp(1, 4) as u8;
    // inversions: `BTN_invert` (one per device axis), or the older check boxes `NewVar_N`
    let inverted = |axis: u8| {
        props.iter().any(|(n, v)| match v {
            crate::uncrashed_files::GvasValue::Enums(list) if n == "BTN_invert" => list
                .get(axis as usize)
                .is_some_and(|s| s.ends_with("::Checked")),
            crate::uncrashed_files::GvasValue::Enum(s) if n == &format!("NewVar_{}", axis + 1) => {
                s.ends_with("::Checked")
            }
            _ => false,
        })
    };
    let axis_of = |s: &str| {
        s.strip_prefix("Axis")
            .and_then(|n| n.parse::<u8>().ok())
            .filter(|n| *n >= 1)
            .map(|n| n - 1)
    };
    let mut c = DeviceControls::of_mode(mode);
    for (i, key) in ["throttle", "Roll", "Pitch", "Yaw"].iter().enumerate() {
        if let Some(index) = text(key).as_deref().and_then(axis_of) {
            c.axes[i] = AxisMap::on(index, inverted(index));
        }
    }
    let control = |s: Option<String>| -> Option<Binding> {
        let s = s?;
        if let Some(n) = s.strip_prefix("Button").and_then(|n| n.parse::<u8>().ok()) {
            return (n >= 1).then(|| Binding::Button {
                device: device.to_string(),
                index: n - 1,
            });
        }
        axis_of(&s).map(|index| Binding::Axis {
            device: device.to_string(),
            index,
            positive: true,
        })
    };
    c.arm = control(text("Arm_Disarm"));
    c.reset = control(text("Reset"));
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(axes: &[f32], buttons: &[bool]) -> PadSnapshot {
        PadSnapshot {
            device: "Radio".into(),
            axes: axes.to_vec(),
            buttons: buttons.to_vec(),
        }
    }

    #[test]
    fn modes_place_the_sticks_as_in_uncrashed() {
        // mode 2: throttle and yaw on the left stick
        let m2 = mode_layout(2);
        assert_eq!(m2.map(|a| a.index), [Some(1), Some(2), Some(3), Some(0)]);
        assert!(m2[0].invert && m2[2].invert, "up is negative on a gamepad");
        // mode 1: throttle on the right stick, pitch on the left
        assert_eq!(
            mode_layout(1).map(|a| a.index),
            [Some(3), Some(2), Some(1), Some(0)]
        );
        assert_eq!(
            mode_layout(3).map(|a| a.index),
            [Some(1), Some(0), Some(3), Some(2)]
        );
        assert_eq!(
            mode_layout(4).map(|a| a.index),
            [Some(3), Some(0), Some(1), Some(2)]
        );
        assert_eq!(DeviceControls::of_mode(9).mode, 4);
    }

    #[test]
    fn calibration_and_inversion() {
        let m = AxisMap {
            index: Some(0),
            invert: false,
            min: -0.8,
            center: 0.1,
            max: 0.9,
        };
        assert!((calibrated(&m, 0.1, false)).abs() < 1e-6);
        assert!((calibrated(&m, 0.9, false) - 1.0).abs() < 1e-6);
        assert!((calibrated(&m, -0.8, false) + 1.0).abs() < 1e-6);
        assert!((calibrated(&m, 0.5, false) - 0.5).abs() < 1e-6);
        assert_eq!(calibrated(&m, 5.0, false), 1.0, "clamped");
        // throttle: min to max, no centre
        assert!((calibrated(&m, -0.8, true) + 1.0).abs() < 1e-6);
        assert!((calibrated(&m, 0.05, true) - 0.0).abs() < 1e-6);
        let inv = AxisMap { invert: true, ..m };
        assert!((calibrated(&inv, 0.9, false) + 1.0).abs() < 1e-6);
        let flat = AxisMap::on(0, false);
        let flat = AxisMap {
            min: 0.0,
            center: 0.0,
            max: 0.0,
            ..flat
        };
        assert_eq!(calibrated(&flat, 0.3, false), 0.0, "no range: no command");
    }

    /// Uncrashed's respawn-point button: assigned like the others, sent on raw axis 7.
    #[test]
    fn save_location_sent_on_axis_7() {
        let mut c = DeviceControls::of_mode(2);
        let b = Binding::Button {
            device: "Radio".into(),
            index: 3,
        };
        assert_eq!(assign(&mut c, Slot::SaveLocation, &b, "Radio"), Ok(()));
        assert_eq!(c.save_location, Some(b));
        let pressed = [pad(&[0.0; 4], &[false, false, false, true])];
        let s = sample("Radio", &c, &pressed).unwrap();
        assert!(s.save_location);
        assert_eq!(raw_axes(&s, false)[7], 1.0);
        assert_eq!(raw_axes(&Sample::default(), false)[7], -1.0, "released");
        clear(&mut c, Slot::SaveLocation);
        assert_eq!(c.save_location, None);
        assert_eq!(Slot::SaveLocation.name(), "Set respawn point");
    }

    #[test]
    fn device_sampled_with_its_mapping() {
        let mut c = DeviceControls::of_mode(2);
        c.arm = Some(Binding::Button {
            device: "Radio".into(),
            index: 1,
        });
        c.reset = Some(Binding::Axis {
            device: "Radio".into(),
            index: 4,
            positive: true,
        });
        // left stick up (throttle full), right stick right (roll), arm pressed, reset switch on
        let pads = [pad(&[0.0, -1.0, 1.0, 0.0, 0.9], &[false, true])];
        let s = sample("Radio", &c, &pads).unwrap();
        assert_eq!(s.axes, [1.0, 1.0, -0.0, 0.0]);
        assert!(s.arm && s.reset && !s.turtle);
        assert_eq!(sample("Other", &c, &pads), None, "device not connected");
        let f = Sample::failsafe();
        assert_eq!(
            (f.axes[0], f.arm),
            (-1.0, false),
            "a lost device: throttle down, disarmed"
        );
        // an axis the device does not have: no command (throttle at its lowest)
        let short = [pad(&[], &[])];
        assert_eq!(
            sample("Radio", &c, &short).unwrap().axes,
            [-1.0, 0.0, 0.0, 0.0]
        );
        let raw = raw_axes(&s, true);
        assert_eq!(raw, [1.0, 1.0, -0.0, 0.0, 1.0, -1.0, 1.0, -1.0]);
    }

    #[test]
    fn input_stats_once_a_second() {
        let mut st = InputStats::default();
        let s = |t: f32, y: f32| Sample {
            axes: [t, 0.0, 0.0, y],
            ..Sample::default()
        };
        assert_eq!(st.add(Some(&s(-1.0, 0.2)), 0), None);
        assert_eq!(st.add(None, 500), None);
        let line = st.add(Some(&s(0.5, -0.4)), 1000).unwrap();
        assert_eq!(
            line,
            "3 frames, 1 without the device; throttle -1.00..+0.50 roll +0.00..+0.00 pitch +0.00..+0.00 yaw -0.40..+0.20"
        );
        // the next second starts afresh
        assert_eq!(st.add(Some(&s(0.0, 0.0)), 1100), None);
    }

    #[test]
    fn reset_twice_goes_back_to_the_start() {
        let mut r = ResetPresses::default();
        assert_eq!(r.update(true, 1000), Some(ResetAction::Crash));
        assert_eq!(r.update(true, 1100), None, "held");
        assert_eq!(r.update(false, 1200), None);
        assert_eq!(r.update(true, 2000), Some(ResetAction::ToStart));
        r.update(false, 2100);
        assert_eq!(
            r.update(true, 2200),
            Some(ResetAction::Crash),
            "a new sequence"
        );
        r.update(false, 2300);
        assert_eq!(
            r.update(true, 2200 + DOUBLE_RESET_MS + 1),
            Some(ResetAction::Crash),
            "too late for a second press"
        );
    }

    #[test]
    fn reset_presses_reach_uncrashed_or_the_start() {
        let mut p = Pilot::default();
        let s = |reset| Sample {
            reset,
            ..Sample::default()
        };
        let (a, back) = p.frame(&s(true), 1000);
        assert!(a[6] > 0.0 && !back, "first press: Uncrashed's crash reset");
        assert!(p.frame(&s(true), 1050).0[6] > 0.0, "held while pressed");
        assert!(p.frame(&s(false), 1100).0[6] < 0.0);
        let (a, back) = p.frame(&s(true), 1500);
        assert!(back, "second press: back to the start");
        assert!(
            a[6] < 0.0,
            "not passed on: Uncrashed would reset on its own"
        );
        assert!(p.frame(&s(true), 1550).0[6] < 0.0, "still not while held");
        assert!(!p.frame(&s(true), 1560).1, "once");
    }

    #[test]
    fn a_device_chosen_is_imported_once() {
        let mut c = Controls::default();
        let mut imported = DeviceControls::of_mode(1);
        imported.axes[0].invert = false;
        let copy = imported.clone();
        assert!(c.choose(Some("Radio".into()), |d| {
            assert_eq!(d, "Radio");
            Some(copy)
        }));
        assert_eq!(c.active(), Some(("Radio", &imported)));
        // chosen again: the mod's own mapping, not imported again
        assert!(!c.choose(Some("Radio".into()), |_| panic!("imported twice")));
        // no Uncrashed settings for this one: mode 2
        assert!(c.choose(Some("Pad".into()), |_| None));
        assert_eq!(c.active().unwrap().1, &DeviceControls::of_mode(2));
        // none: Uncrashed reads the devices itself, the mappings are kept
        assert!(!c.choose(None, |_| None));
        assert_eq!(c.active(), None);
        assert_eq!(c.devices.len(), 2);
    }

    #[test]
    fn imported_from_the_file_of_the_device() {
        use crate::uncrashed_files::tests::{Prop, gvas};
        let dir = std::env::temp_dir().join(format!("ucb-rc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = gvas(&[("throttle", Prop::S("Axis3")), ("ModeRC", Prop::I(1))]);
        // Uncrashed's name: the first 17 characters, case kept
        std::fs::write(dir.join("RC_TBS Tango 2 Pro (.sav"), &save).unwrap();
        let c = import_from(&dir, "TBS Tango 2 Pro (USB)").unwrap();
        assert_eq!((c.mode, c.axes[0].index), (1, Some(2)));
        // another case in SDL's name: found as well
        assert!(import_from(&dir, "tbs tango 2 pro (usb)").is_some());
        assert_eq!(import_from(&dir, "Another"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saved_and_read_back() {
        let mut c = Controls::default();
        c.choose(Some("TX16S Joystick".into()), |_| None);
        let d = c.devices.get_mut("TX16S Joystick").unwrap();
        d.axes[1].min = -0.9;
        d.turtle = Some(Binding::Button {
            device: "TX16S Joystick".into(),
            index: 3,
        });
        let s = crate::config::Settings {
            controls: c.clone(),
            ..crate::config::Settings::default()
        };
        let text = toml::to_string(&s).unwrap();
        let back: crate::config::Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.controls, c);
        // older settings without controls
        let old: crate::config::Settings = toml::from_str("ui_scale = 1.0").unwrap();
        assert_eq!(old.controls, Controls::default());
    }

    #[test]
    fn a_stick_moved_assigns_its_axis() {
        let mut c = DeviceControls::of_mode(2);
        let axis = |index, positive| Binding::Axis {
            device: "Radio".into(),
            index,
            positive,
        };
        // throttle pushed up: the axis grows, not inverted
        assert_eq!(
            assign(&mut c, Slot::Axis(0), &axis(2, true), "Radio"),
            Ok(())
        );
        assert_eq!(c.axes[0], AxisMap::on(2, false));
        // roll pushed right on an axis that falls: inverted
        assert_eq!(
            assign(&mut c, Slot::Axis(1), &axis(0, false), "Radio"),
            Ok(())
        );
        assert_eq!(c.axes[1], AxisMap::on(0, true));
        // its calibration is kept when the same axis is assigned again
        c.axes[1].min = -0.8;
        assign(&mut c, Slot::Axis(1), &axis(0, true), "Radio").unwrap();
        assert_eq!((c.axes[1].invert, c.axes[1].min), (false, -0.8));
        // a button is not a stick; another device is not the one flying
        let button = Binding::Button {
            device: "Radio".into(),
            index: 3,
        };
        assert!(assign(&mut c, Slot::Axis(2), &button, "Radio").is_err());
        assert!(assign(&mut c, Slot::Axis(2), &axis(1, true), "Pad").is_err());
        assert!(assign(&mut c, Slot::Arm, &Binding::Key { vk: 0x41 }, "Radio").is_err());
        // buttons and switches for arm, turtle, reset
        assert_eq!(assign(&mut c, Slot::Arm, &button, "Radio"), Ok(()));
        assert_eq!(assign(&mut c, Slot::Reset, &axis(5, true), "Radio"), Ok(()));
        assert_eq!(
            (c.arm.clone(), c.reset.clone()),
            (Some(button), Some(axis(5, true)))
        );
        clear(&mut c, Slot::Arm);
        clear(&mut c, Slot::Axis(3));
        assert_eq!((c.arm.as_ref(), c.axes[3].index), (None, None));
    }

    #[test]
    fn calibration_from_the_sticks_moved() {
        let mut c = DeviceControls::of_mode(2);
        c.axes = [
            AxisMap::on(2, false),
            AxisMap::on(0, false),
            AxisMap::on(1, true),
            AxisMap::on(3, false),
        ];
        // extents seen while the sticks went round, then their rest position
        let extents = [(-0.9, 0.95), (-0.7, 0.8), (-1.0, 0.98), (0.0, 0.1)];
        let rest = [0.05, -0.02, -0.98, 0.04];
        let still = calibrate(&mut c, &extents, &rest);
        assert_eq!(still, ["Yaw"], "an axis barely moved keeps its calibration");
        assert_eq!(
            (c.axes[1].min, c.axes[1].center, c.axes[1].max),
            (-0.9, 0.05, 0.95)
        );
        assert_eq!(
            (c.axes[2].min, c.axes[2].center, c.axes[2].max),
            (-0.7, -0.02, 0.8)
        );
        // throttle: its ends only
        assert_eq!((c.axes[0].min, c.axes[0].max), (-1.0, 0.98));
        assert_eq!(c.axes[3], AxisMap::on(3, false));
    }

    #[test]
    fn mode_change_swaps_the_functions_of_the_sticks() {
        // a radio in mode 2: throttle axis 2, roll 0, pitch 1, yaw 3, calibrated
        let mut c = DeviceControls::of_mode(2);
        c.axes = [
            AxisMap {
                min: -0.9,
                ..AxisMap::on(2, false)
            },
            AxisMap::on(0, false),
            AxisMap {
                center: 0.1,
                ..AxisMap::on(1, true)
            },
            AxisMap::on(3, false),
        ];
        let before = c.axes;
        set_mode(&mut c, 1);
        assert_eq!(c.mode, 1);
        // mode 1: throttle and pitch swap sticks, roll and yaw stay
        assert_eq!(c.axes, [before[2], before[1], before[0], before[3]]);
        set_mode(&mut c, 3);
        // mode 3: throttle back on the left stick as in mode 2, roll and yaw swapped
        assert_eq!(c.axes, [before[0], before[3], before[2], before[1]]);
        set_mode(&mut c, 2);
        assert_eq!(c.axes, before, "back to where it was");
        set_mode(&mut c, 2);
        assert_eq!(c.axes, before);
    }

    #[test]
    fn uncrashed_file_names() {
        assert_eq!(
            rc_file_name("XboxController Xbox One"),
            "RC_XboxController Xb.sav"
        );
        assert_eq!(rc_file_name("HID Interface"), "RC_HID Interface.sav");
    }

    #[test]
    fn mapping_imported_from_uncrashed() {
        use crate::uncrashed_files::tests::{Prop, gvas};
        let b = gvas(&[
            ("throttle", Prop::S("Axis5")),
            ("Pitch", Prop::S("Axis2")),
            ("Roll", Prop::S("Axis1")),
            ("Reset", Prop::S("Axis6")),
            ("Arm_Disarm", Prop::S("Button1")),
            ("ModeRC", Prop::I(3)),
            ("BTN_invert", Prop::Enums(&["U", "C", "U", "U", "U"])),
        ]);
        let c = from_uncrashed(&b, "Radio").unwrap();
        assert_eq!(c.mode, 3);
        assert_eq!(c.axes[0].index, Some(4));
        assert_eq!(c.axes[2], AxisMap::on(1, true), "Axis2 inverted");
        assert_eq!(c.axes[1], AxisMap::on(0, false));
        // yaw not saved: the mode's
        assert_eq!(c.axes[3], mode_layout(3)[3]);
        assert_eq!(
            c.arm,
            Some(Binding::Button {
                device: "Radio".into(),
                index: 0
            })
        );
        assert_eq!(
            c.reset,
            Some(Binding::Axis {
                device: "Radio".into(),
                index: 5,
                positive: true
            })
        );
        assert_eq!(from_uncrashed(b"not a save", "Radio"), None);
    }

    /// Against the player's files: `UCB_RC=<...\RC> cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the player's Uncrashed settings"]
    fn the_players_devices() {
        let dir = std::env::var("UCB_RC").expect("UCB_RC");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("RC_") || !name.ends_with(".sav") || name == "RC_actual.sav" {
                continue;
            }
            let c = from_uncrashed(&std::fs::read(e.path()).unwrap(), "dev");
            println!("{name}: {c:?}");
            assert!(c.is_some(), "{name}");
        }
    }
}
