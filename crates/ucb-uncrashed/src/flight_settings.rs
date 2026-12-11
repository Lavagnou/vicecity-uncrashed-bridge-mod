// SPDX-License-Identifier: GPL-3.0-or-later
//! The player's flight settings in Uncrashed (RE notes § 15): propeller damage, infinite
//! battery, camera angle and drone volume. Uncrashed's own values are read once per controller,
//! before the mod changes any; the mod's are then applied in memory, never saved.

use ucb_proto::{FlightSettings, UncrashedSettings, VideoSystem};

use crate::rates::controller_of;
use crate::ue::{UObjectPtr, Ue, mem};
use crate::world::method;

/// `FProperty` size in UE 4.27: a `FBoolProperty`'s byte offset and field mask follow.
const PROP_SIZE: usize = 0x78;
/// The mix and sound class of Uncrashed's "effects / drone sound" volume.
const EFFECTS_MIX: &str = "/Game/AntizeMenu/Sounds/ClassesAndMixes/SM_Effects.SM_Effects";
const EFFECTS_CLASS: &str = "/Game/AntizeMenu/Sounds/ClassesAndMixes/SC_Effects.SC_Effects";
/// `W_TemplateAudio_C::SettingName` of the effects volume.
const EFFECTS_SETTING: u8 = 2;
/// `W_TemplateAudio_C::SettingName` of the master volume ("Volume général"), which multiplies
/// every sound, the drone's included.
const MASTER_SETTING: u8 = 0;
/// Lowest master volume offset (a muted master would ask for an endless gain).
const MIN_MASTER: f32 = 0.05;

/// The effects class override that makes the drone sound at `volume` whatever Uncrashed's
/// master volume (unknown: `volume` as it is).
#[must_use]
pub fn effects_override(volume: f32, master: Option<f32>) -> f32 {
    match master.filter(|m| m.is_finite()) {
        Some(m) => volume / m.max(MIN_MASTER),
        None => volume,
    }
}

/// The effects class override for the drone sound: silent while Uncrashed is paused (Unreal's
/// game pause leaves the motors humming at their last throttle), else the mod's volume over the
/// master; `None`: no override, Uncrashed's own volume.
#[must_use]
pub fn drone_gain(paused: bool, volume: Option<f32>, master: Option<f32>) -> Option<f32> {
    if paused {
        Some(0.0)
    } else {
        volume.map(|v| effects_override(v, master))
    }
}

/// Uncrashed's own values, read once per controller before the mod changes any.
#[derive(Debug, Default)]
pub struct Capture {
    controller: Option<UObjectPtr>,
    values: UncrashedSettings,
    /// Next time the missing camera angle or volume may be read again.
    retry_ms: u64,
}

/// How often a missing camera angle or volume is read again.
const RETRY_MS: u64 = 1000;

impl Capture {
    /// Reads Uncrashed's values with `read` when `controller` is new.
    pub fn update(
        &mut self,
        controller: Option<UObjectPtr>,
        read: impl FnOnce() -> UncrashedSettings,
    ) {
        if controller.is_some() && controller != self.controller {
            self.values = read();
            self.controller = controller;
        }
    }

    /// Reads again, at most every [`RETRY_MS`], the camera angle and volume still unknown
    /// (their sources, the save and the options, are never changed by the mod).
    pub fn fill_missing(&mut self, now_ms: u64, read: impl FnOnce() -> (Option<f32>, Option<f32>)) {
        let v = &mut self.values;
        if v.cam_angle_deg().is_some() && v.volume().is_some() || now_ms < self.retry_ms {
            return;
        }
        self.retry_ms = now_ms + RETRY_MS;
        let (angle, volume) = read();
        if v.cam_angle_deg().is_none()
            && let Some(a) = angle
        {
            v.set_cam_angle_deg(a);
        }
        if v.volume().is_none()
            && let Some(x) = volume
        {
            v.set_volume(x);
        }
    }

    /// Uncrashed's values (unknown until read).
    #[must_use]
    pub fn values(&self) -> UncrashedSettings {
        self.values
    }

    /// Uncrashed's values for `controller` are read: the mod's may now be applied.
    #[must_use]
    pub fn ready_for(&self, controller: Option<UObjectPtr>) -> bool {
        controller.is_some() && controller == self.controller
    }
}

/// `FBoolProperty` after `FProperty`: FieldSize, ByteOffset, ByteMask, FieldMask.
const BOOL_BYTE_OFFSET: usize = 1;
const BOOL_BYTE_MASK: usize = 2;
const BOOL_FIELD_MASK: usize = 3;

/// Address, byte mask and field mask of `obj`'s bool property `name`.
fn bool_field(ue: &Ue, obj: UObjectPtr, name: &str) -> Option<(usize, u8, u8)> {
    let k = ue.class_of(obj)?;
    let p = ue.property(k, name)?;
    let off = ue.property_offset(k, name)?;
    let byte = usize::from(mem::read::<u8>(p + PROP_SIZE + BOOL_BYTE_OFFSET)?);
    let byte_mask = mem::read::<u8>(p + PROP_SIZE + BOOL_BYTE_MASK)?;
    let field_mask = mem::read::<u8>(p + PROP_SIZE + BOOL_FIELD_MASK)?;
    Some((obj.0 + off + byte, byte_mask, field_mask))
}

/// The byte holding a bool once set to `v`, as `FBoolProperty::SetPropertyValue` writes it: a
/// native `bool` gets 0 or 1, a bitfield only its bit.
#[must_use]
pub fn bool_byte(old: u8, byte_mask: u8, field_mask: u8, v: bool) -> u8 {
    (old & !field_mask) | if v { byte_mask } else { 0 }
}

fn read_bool(ue: &Ue, obj: UObjectPtr, name: &str) -> Option<bool> {
    let (at, _, field_mask) = bool_field(ue, obj, name)?;
    mem::read::<u8>(at).map(|b| b & field_mask != 0)
}

pub(crate) fn write_bool(ue: &Ue, obj: UObjectPtr, name: &str, v: bool) -> bool {
    let Some((at, byte_mask, field_mask)) = bool_field(ue, obj, name) else {
        return false;
    };
    let Some(b) = mem::read::<u8>(at) else {
        return false;
    };
    // SAFETY: a bool property of a live object, in memory only.
    unsafe { (at as *mut u8).write(bool_byte(b, byte_mask, field_mask, v)) };
    true
}

/// Has Uncrashed loaded the player's settings onto `pawn`'s controller? Before that, what the
/// mod applies would be overwritten.
#[must_use]
pub fn settings_loaded(ue: &Ue, pawn: UObjectPtr) -> bool {
    controller_of(ue, pawn).and_then(|c| read_bool(ue, c, "SettingsLoaded")) == Some(true)
}

/// The live effects volume widget of Uncrashed's options: its value is the player's setting.
fn effects_volume(ue: &Ue) -> Option<f32> {
    audio_setting(ue, EFFECTS_SETTING)
}

/// A live volume widget of Uncrashed's options (`SettingName` `setting`): the player's value.
fn audio_setting(ue: &Ue, setting_name: u8) -> Option<f32> {
    let k = ue.find_class("W_TemplateAudio_C")?;
    let setting = ue.property_offset(k, "SettingName")?;
    let value = ue.property_offset(k, "SoundValue")?;
    ue.all_of(k)
        .into_iter()
        .filter(|&w| ue.path_name(w).starts_with("/Engine/Transient"))
        .find(|&w| mem::read::<u8>(w.0 + setting) == Some(setting_name))
        .and_then(|w| mem::read::<f32>(w.0 + value))
}

/// Uncrashed's own flight settings for `pawn` (whatever can be read).
#[must_use]
pub fn read_uncrashed(ue: &Ue, pawn: UObjectPtr) -> UncrashedSettings {
    let mut s = UncrashedSettings::default();
    if let Some(c) = controller_of(ue, pawn) {
        if let Some(k) = ue.class_of(c)
            && let Some(o) = ue.property_offset(k, "PropellerSensitivity")
            && let Some(d) = mem::read::<u8>(c.0 + o)
        {
            s.set_damage(d);
        }
        if let Some(simulated) = read_bool(ue, c, "SimulateBattery") {
            s.set_infinite_battery(!simulated);
        }
        if let Some(v) = video_byte(ue, c).and_then(VideoSystem::from_u8) {
            s.set_video(v);
        }
    }
    let (angle, volume) = read_view(ue, pawn);
    if let Some(a) = angle {
        s.set_cam_angle_deg(a);
    }
    if let Some(v) = volume {
        s.set_volume(v);
    }
    s
}

/// Uncrashed's camera angle (from its save) and drone volume (from its options).
#[must_use]
pub fn read_view(ue: &Ue, pawn: UObjectPtr) -> (Option<f32>, Option<f32>) {
    let angle =
        method(ue, pawn, "GetAngleCamFromSave", |_| {}).and_then(|c| c.get::<f32>("ReturnValue"));
    (angle, effects_volume(ue))
}

/// Applies the mod's flight settings to `pawn`, in memory (the drone silent while `paused`).
/// Returns what could not be applied.
pub fn apply(ue: &Ue, pawn: UObjectPtr, s: &FlightSettings, paused: bool) -> Vec<&'static str> {
    let mut missing = Vec::new();
    match controller_of(ue, pawn) {
        Some(c) => {
            let damage = ue
                .class_of(c)
                .and_then(|k| ue.property_offset(k, "PropellerSensitivity"))
                .map(|o| {
                    // SAFETY: the live controller's enum byte, in memory only.
                    unsafe { ((c.0 + o) as *mut u8).write(s.damage) };
                });
            if damage.is_none() {
                missing.push("propeller damage");
            }
            if !write_bool(ue, c, "SimulateBattery", !s.infinite_battery) {
                missing.push("battery");
            }
            if !set_video(ue, pawn, c, s.video) {
                missing.push("video system");
            }
        }
        None => missing.extend(["propeller damage", "battery", "video system"]),
    }
    if method(ue, pawn, "SetAndApplyCamAngle", |c| {
        c.set("AngleCamFPV", s.cam_angle_deg);
    })
    .is_none()
    {
        missing.push("camera angle");
    }
    let master = audio_setting(ue, MASTER_SETTING);
    let effects = drone_gain(paused, Some(s.volume), master).unwrap_or(s.volume);
    crate::log!(
        "drone volume {:.2}: effects {effects:.2} over master {master:?}{}",
        s.volume,
        if paused { " (paused: silent)" } else { "" }
    );
    if !set_volume(ue, pawn, effects) {
        missing.push("volume");
    }
    missing
}

/// The controller's `VideoSignalType` byte (a [`VideoSystem`] value).
fn video_byte(ue: &Ue, controller: UObjectPtr) -> Option<u8> {
    let o = ue.property_offset(ue.class_of(controller)?, "VideoSignalType")?;
    mem::read::<u8>(controller.0 + o)
}

/// The byte to write for `wanted` when the controller holds `current` (`None`: nothing to do;
/// switching to the same system would add its camera effect a second time).
#[must_use]
pub fn video_switch(current: Option<u8>, wanted: VideoSystem) -> Option<u8> {
    let current = current?;
    (current != wanted as u8).then_some(wanted as u8)
}

/// Uncrashed's video system set to `v`, in memory, its camera refreshed as its options do: its
/// own effect (seen on its OSD image) follows the mod's choice. Returns whether it could be read.
pub(crate) fn set_video(ue: &Ue, pawn: UObjectPtr, controller: UObjectPtr, v: VideoSystem) -> bool {
    let Some(o) = ue
        .class_of(controller)
        .and_then(|k| ue.property_offset(k, "VideoSignalType"))
    else {
        return false;
    };
    let Some(byte) = video_switch(mem::read::<u8>(controller.0 + o), v) else {
        return true;
    };
    // SAFETY: the live controller's enum byte, in memory only.
    unsafe { ((controller.0 + o) as *mut u8).write(byte) };
    // no signal loss: the mod draws its own picture, Uncrashed's only shows on its OSD
    if method(ue, pawn, "Refresh Cam Video Mode", |c| {
        c.set("#EffectiveSignalLoss", 0u8);
    })
    .is_none()
    {
        crate::log!("video system set to {v:?}, the camera not refreshed");
    }
    true
}

/// The drone sound for a pause (`paused`) or a resume: silent, or back to the mod's `volume`
/// (`None`: Uncrashed's own). `world_context`: any live object of Uncrashed's world.
pub fn sync_drone_sound(
    ue: &Ue,
    world_context: UObjectPtr,
    paused: bool,
    volume: Option<f32>,
) -> bool {
    match drone_gain(paused, volume, audio_setting(ue, MASTER_SETTING)) {
        Some(g) => set_volume(ue, world_context, g),
        // Uncrashed sets its own effects volume through the same mix: its value back
        None => set_volume(ue, world_context, effects_volume(ue).unwrap_or(1.0)),
    }
}

/// The effects (drone sound) volume, through a sound mix override: Uncrashed's own setting
/// stays as it is.
fn set_volume(ue: &Ue, world_context: UObjectPtr, volume: f32) -> bool {
    let (Some(statics), Some(mix), Some(class)) = (
        ue.find_path("/Script/Engine.Default__GameplayStatics"),
        ue.find_path(EFFECTS_MIX),
        ue.find_path(EFFECTS_CLASS),
    ) else {
        return false;
    };
    let set = method(ue, statics, "SetSoundMixClassOverride", |c| {
        c.set("WorldContextObject", world_context)
            .set("InSoundMixModifier", mix)
            .set("InSoundClass", class)
            .set("Volume", volume)
            .set("Pitch", 1.0f32)
            .set("FadeInTime", 0.1f32)
            .set("bApplyToChildren", true);
    });
    let push = method(ue, statics, "PushSoundMixModifier", |c| {
        c.set("WorldContextObject", world_context)
            .set("InSoundMixModifier", mix);
    });
    set.is_some() && push.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_drone_is_silent() {
        // paused, the drone's motors would hum on at their last throttle (Unreal's game pause
        // leaves Uncrashed's drone sound playing)
        assert_eq!(drone_gain(true, Some(0.6), Some(0.5)), Some(0.0));
        assert_eq!(drone_gain(true, None, None), Some(0.0));
        // flying: the mod's volume, over the master
        assert_eq!(drone_gain(false, Some(0.6), Some(0.5)), Some(1.2));
        // flying without a volume from the mod: Uncrashed's own (override taken away)
        assert_eq!(drone_gain(false, None, Some(0.5)), None);
    }

    #[test]
    fn mod_volume_offsets_the_master() {
        // Uncrashed's master volume multiplies the drone's: the mod's 100 % must stay 100 %
        let g = effects_override(1.0, Some(0.131));
        assert!((g * 0.131 - 1.0).abs() < 1e-5, "{g}");
        assert_eq!(effects_override(0.5, Some(1.0)), 0.5);
        assert_eq!(effects_override(0.7, None), 0.7, "master unknown: as it is");
        assert!(
            effects_override(1.0, Some(0.0)).is_finite(),
            "a muted master"
        );
        assert_eq!(effects_override(0.0, Some(0.131)), 0.0);
    }
    use super::video_switch;
    use crate::rates::Wanted;
    use crate::ue::UObjectPtr;
    use ucb_proto::{FlightSettings, UncrashedSettings};

    fn mods() -> FlightSettings {
        FlightSettings {
            damage: 0,
            infinite_battery: true,
            cam_angle_deg: 40.0,
            volume: 0.2,
            video: ucb_proto::VideoSystem::Analog,
        }
    }

    /// Uncrashed's camera is switched (and its effects rebuilt) only when its video system
    /// changes: a refresh with the same one would add its effect a second time.
    #[test]
    fn video_switched_only_when_it_changes() {
        use ucb_proto::VideoSystem;
        assert_eq!(video_switch(Some(1), VideoSystem::Analog), Some(0));
        assert_eq!(video_switch(Some(0), VideoSystem::Digital), Some(1));
        assert_eq!(video_switch(Some(0), VideoSystem::Analog), None);
        assert_eq!(video_switch(Some(1), VideoSystem::Digital), None);
        // unreadable: nothing written
        assert_eq!(video_switch(None, VideoSystem::Analog), None);
    }

    #[test]
    fn wanted_once_per_drone() {
        let mut w = Wanted::<FlightSettings>::default();
        let a = UObjectPtr(0x1000);
        assert_eq!(w.due(Some(a)), None, "nothing asked");
        w.set(mods());
        assert_eq!(w.due(Some(a)), Some(mods()));
        w.applied(a);
        assert_eq!(w.due(Some(a)), None);
        assert_eq!(w.due(Some(UObjectPtr(0x2000))), Some(mods()));
    }

    /// Uncrashed's values are read before the mod's are applied, and kept afterwards: the
    /// controller now holds the mod's.
    #[test]
    fn uncrashed_values_kept_after_apply() {
        let mut c = Capture::default();
        let uncrashed = UncrashedSettings::known(2, false, 25.0, 0.6);
        let mut reads = 0;
        let c1 = UObjectPtr(0x10);
        c.update(Some(c1), || {
            reads += 1;
            uncrashed
        });
        // the mod's values now in the controller: not read again
        c.update(Some(c1), || {
            reads += 1;
            UncrashedSettings::known(0, true, 40.0, 0.2)
        });
        assert_eq!(reads, 1);
        assert_eq!(c.values(), uncrashed);
        // a new controller (new level): read again
        c.update(Some(UObjectPtr(0x20)), || {
            reads += 1;
            uncrashed
        });
        assert_eq!(reads, 2);
        assert!(c.ready_for(Some(UObjectPtr(0x20))));
        assert!(!c.ready_for(Some(c1)));
    }

    /// The camera angle and the volume (whose sources the mod never changes) are read again,
    /// at most once a second, until known; a value known stays.
    #[test]
    fn missing_values_read_again() {
        let mut c = Capture::default();
        let mut partial = UncrashedSettings::default();
        partial.set_damage(2);
        partial.set_infinite_battery(false);
        let c1 = UObjectPtr(0x10);
        c.update(Some(c1), || partial);
        c.fill_missing(0, || (Some(25.0), None));
        assert_eq!(c.values().cam_angle_deg(), Some(25.0));
        assert_eq!(c.values().volume(), None);
        c.fill_missing(500, || panic!("read again too soon"));
        c.fill_missing(1000, || (Some(99.0), Some(0.6)));
        assert_eq!(c.values().cam_angle_deg(), Some(25.0), "known: kept");
        assert_eq!(c.values().volume(), Some(0.6));
        c.fill_missing(5000, || panic!("all known"));
    }

    #[test]
    fn published_unknown_until_read() {
        assert_eq!(Capture::default().values(), UncrashedSettings::default());
        assert!(!Capture::default().ready_for(Some(UObjectPtr(0x10))));
    }

    /// A native `bool` (byte mask 1, field mask 0xFF) is written 0 or 1, never 0xFF; a bitfield
    /// keeps its other bits.
    #[test]
    fn bools_written_as_unreal_does() {
        assert_eq!(bool_byte(0, 1, 0xFF, true), 1);
        assert_eq!(bool_byte(1, 1, 0xFF, false), 0);
        assert_eq!(bool_byte(0b1010, 0b0100, 0b0100, true), 0b1110);
        assert_eq!(bool_byte(0b1110, 0b0100, 0b0100, false), 0b1010);
    }

    /// The respawn-point button is raw axis 7, after arm, turtle and reset.
    #[test]
    fn save_location_on_axis_7() {
        assert_eq!(
            crate::drone::BUTTONS,
            [
                ("Arm", 4),
                ("TurtleMode", 5),
                ("Reset", 6),
                ("SaveLocation", 7)
            ]
        );
    }
}
