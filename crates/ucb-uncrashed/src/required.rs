// SPDX-License-Identifier: GPL-3.0-or-later
//! The Uncrashed names the bridge needs, checked before any hook is installed.

use crate::ue::Ue;

pub struct Required {
    pub classes: &'static [&'static str],
    pub functions: &'static [(&'static str, &'static str)],
    pub properties: &'static [(&'static str, &'static str)],
}

/// What Uncrashed must expose for the bridge to work (`docs/re-notes.md` § 2 to 8).
pub const REQUIRED: Required = Required {
    classes: &[
        "BP_FPVDrone_Pawn_C",
        "BetaflightDronePawn",
        "DronePawn",
        "BetaflightComponent",
        "DronePhysicsComponent",
        "AC_InputsComponent_C",
        "BP_MyController_C",
        "VirtualAxis",
        "VirtualButton",
        "ProceduralMeshComponent",
        "GameplayStatics",
        "KismetSystemLibrary",
        "KismetStringLibrary",
        "Actor",
    ],
    functions: &[
        ("GameplayStatics", "OpenLevel"),
        ("GameplayStatics", "SetGamePaused"),
        ("GameplayStatics", "BeginDeferredActorSpawnFromClass"),
        ("GameplayStatics", "FinishSpawningActor"),
        ("KismetSystemLibrary", "QuitGame"),
        ("KismetStringLibrary", "Conv_StringToName"),
        ("Actor", "AddComponentByClass"),
        ("Actor", "K2_DestroyActor"),
        ("Actor", "K2_GetActorLocation"),
        ("Actor", "K2_GetActorRotation"),
        ("Actor", "GetVelocity"),
        ("SceneComponent", "K2_GetComponentLocation"),
        ("SceneComponent", "K2_GetComponentRotation"),
        ("ProceduralMeshComponent", "CreateMeshSection"),
        ("PrimitiveComponent", "SetCollisionEnabled"),
        ("PrimitiveComponent", "SetPhysMaterialOverride"),
        ("DronePawn", "SafeTeleport"),
        ("BetaflightComponent", "IsArmed"),
        ("VirtualAxis", "UpdateValue"),
        ("VirtualAxis", "GetValue"),
        ("VirtualButton", "UpdateValueFromButton"),
        ("VirtualButton", "GetValueAsAxis"),
    ],
    properties: &[
        ("BetaflightDronePawn", "betaflight"),
        ("BetaflightDronePawn", "PropsDamage"),
        ("Pawn", "Controller"),
        ("Actor", "Owner"),
        ("BP_FPVDrone_Pawn_C", "CameraFPV"),
        ("CameraComponent", "FieldOfView"),
        ("BP_MyController_C", "AC_InputsComponent"),
        ("AC_InputsComponent_C", "Throttle"),
        ("AC_InputsComponent_C", "Roll"),
        ("AC_InputsComponent_C", "Pitch"),
        ("AC_InputsComponent_C", "Yaw"),
        ("AC_InputsComponent_C", "Arm"),
    ],
};

pub trait Lookup {
    fn has_class(&self, class: &str) -> bool;
    fn has_function(&self, class: &str, function: &str) -> bool;
    fn has_property(&self, class: &str, property: &str) -> bool;
}

impl Lookup for Ue {
    fn has_class(&self, class: &str) -> bool {
        self.find_class(class).is_some()
    }
    fn has_function(&self, class: &str, function: &str) -> bool {
        self.find_class(class)
            .and_then(|c| self.find_function(c, function))
            .is_some()
    }
    fn has_property(&self, class: &str, property: &str) -> bool {
        self.find_class(class)
            .and_then(|c| self.property(c, property))
            .is_some()
    }
}

/// The missing names, in the order of `r` (`Class` or `Class.member`).
pub fn missing(ue: &dyn Lookup, r: &Required) -> Vec<String> {
    let classes = r
        .classes
        .iter()
        .filter(|c| !ue.has_class(c))
        .map(|c| c.to_string());
    let functions = r
        .functions
        .iter()
        .filter(|(c, f)| !ue.has_function(c, f))
        .map(|(c, f)| format!("{c}.{f}"));
    let properties = r
        .properties
        .iter()
        .filter(|(c, p)| !ue.has_property(c, p))
        .map(|(c, p)| format!("{c}.{p}"));
    classes.chain(functions).chain(properties).collect()
}

/// `missing: a, b, …`, truncated to 255 bytes on a character boundary.
pub fn missing_message(names: &[String]) -> String {
    let mut m = format!("missing: {}", names.join(", "));
    if m.len() > 255 {
        let mut cut = 252;
        while !m.is_char_boundary(cut) {
            cut -= 1;
        }
        m.truncate(cut);
        m.push('…');
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeUe;

    impl Lookup for FakeUe {
        fn has_class(&self, c: &str) -> bool {
            c != "BetaflightComponent"
        }
        fn has_function(&self, c: &str, f: &str) -> bool {
            self.has_class(c) && !(c == "DronePawn" && f == "SafeTeleport")
        }
        fn has_property(&self, c: &str, _p: &str) -> bool {
            self.has_class(c)
        }
    }

    #[test]
    fn missing_required_names_listed() {
        let r = Required {
            classes: &["DronePawn", "BetaflightComponent"],
            functions: &[("DronePawn", "SafeTeleport"), ("Actor", "GetVelocity")],
            properties: &[("BetaflightDronePawn", "betaflight")],
        };
        assert_eq!(
            missing(&FakeUe, &r),
            vec!["BetaflightComponent", "DronePawn.SafeTeleport"]
        );
        // in the real list, BetaflightComponent is also missing as the owner of IsArmed
        let m = missing(&FakeUe, &REQUIRED);
        assert_eq!(&m[..2], &["BetaflightComponent", "DronePawn.SafeTeleport"]);
        assert_eq!(m[2], "BetaflightComponent.IsArmed");
    }

    #[test]
    fn message_truncated_cleanly() {
        let names: Vec<String> = (0..100).map(|i| format!("ForeignClass{i}")).collect();
        let m = missing_message(&names);
        assert!(m.len() <= 255, "{} bytes", m.len());
        assert!(m.starts_with("missing: ForeignClass0, ForeignClass1"));
        assert!(std::str::from_utf8(m.as_bytes()).is_ok());
    }
}
