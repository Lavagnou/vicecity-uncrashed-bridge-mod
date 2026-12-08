// SPDX-License-Identifier: GPL-3.0-or-later
//! The binding that starts and stops FPV mode, assigned in the menu: a
//! keyboard key, a button, or an axis (radio switch) of a gamepad. Key and
//! button: each press toggles. Axis: the position is the mode (active side =
//! flying).

use serde::{Deserialize, Serialize};

/// Distance from the rest position beyond which an axis counts as "moved" (assignment).
pub const CAPTURE_TRAVEL: f32 = 0.6;
/// Beyond this, an axis is on the active side.
pub const ACTIVE_THRESHOLD: f32 = 0.5;
/// Rejected keys: F9 and F10 (larp), F11 (mod menu), Escape.
pub const RESERVED_KEYS: [u16; 4] = [0x78, 0x79, 0x7A, 0x1B];

/// The binding assigned to FPV mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Binding {
    /// Keyboard key (Windows virtual-key code).
    Key { vk: u16 },
    /// Button `index` of the device named `device` (SDL name).
    Button { device: String, index: u8 },
    /// Axis `index`; `positive`: the active side is the positive side.
    Axis {
        device: String,
        index: u8,
        positive: bool,
    },
}

/// Why an assignment is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Reserved,
}

/// The state of a device at one instant.
#[derive(Clone, Debug, PartialEq)]
pub struct PadSnapshot {
    pub device: String,
    /// −1 to 1.
    pub axes: Vec<f32>,
    pub buttons: Vec<bool>,
}

/// The first binding triggered since `rest`: a key held down, a button
/// pressed, or an axis more than [`CAPTURE_TRAVEL`] away from its rest
/// position. Reserved keys are rejected.
#[must_use]
pub fn capture(
    rest: &[PadSnapshot],
    now: &[PadSnapshot],
    keys_down: &[u16],
) -> Option<Result<Binding, Rejection>> {
    if let Some(&vk) = keys_down.first() {
        return Some(if RESERVED_KEYS.contains(&vk) {
            Err(Rejection::Reserved)
        } else {
            Ok(Binding::Key { vk })
        });
    }
    for pad in now {
        let before = rest.iter().find(|r| r.device == pad.device);
        for (i, &down) in pad.buttons.iter().enumerate() {
            let was = before
                .and_then(|r| r.buttons.get(i))
                .copied()
                .unwrap_or(false);
            if down && !was {
                return Some(Ok(Binding::Button {
                    device: pad.device.clone(),
                    index: i as u8,
                }));
            }
        }
        for (i, &v) in pad.axes.iter().enumerate() {
            let was = before.and_then(|r| r.axes.get(i)).copied().unwrap_or(0.0);
            if (v - was).abs() > CAPTURE_TRAVEL {
                return Some(Ok(Binding::Axis {
                    device: pad.device.clone(),
                    index: i as u8,
                    positive: v > was,
                }));
            }
        }
    }
    None
}

/// Is the binding triggered? `None`: its device is absent.
pub fn active(b: &Binding, pads: &[PadSnapshot], key_down: impl Fn(u16) -> bool) -> Option<bool> {
    match b {
        Binding::Key { vk } => Some(key_down(*vk)),
        Binding::Button { device, index } => {
            let pad = pads.iter().find(|p| &p.device == device)?;
            pad.buttons.get(usize::from(*index)).copied()
        }
        Binding::Axis {
            device,
            index,
            positive,
        } => {
            let pad = pads.iter().find(|p| &p.device == device)?;
            let v = *pad.axes.get(usize::from(*index))?;
            Some(if *positive {
                v > ACTIVE_THRESHOLD
            } else {
                v < -ACTIVE_THRESHOLD
            })
        }
    }
}

/// Tracking of a binding from frame to frame.
#[derive(Debug, Default)]
pub struct Trigger {
    last: Option<bool>,
}

impl Trigger {
    /// The mode wanted after this frame (`Some(true)`: flying), or `None` if
    /// nothing changes. The first value seen does not count.
    pub fn update(&mut self, b: &Binding, active: Option<bool>, flying: bool) -> Option<bool> {
        let now = active?;
        let before = self.last.replace(now)?;
        if now == before {
            return None;
        }
        match b {
            Binding::Key { .. } | Binding::Button { .. } => now.then_some(!flying),
            Binding::Axis { .. } => (now != flying).then_some(now),
        }
    }
}

/// Name of a keyboard key (virtual-key code).
fn key_name(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x09 => "Tab".into(),
        0x10 | 0xA0 | 0xA1 => "Shift".into(),
        0x11 | 0xA2 | 0xA3 => "Ctrl".into(),
        0x12 | 0xA4 | 0xA5 => "Alt".into(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        _ => format!("{vk:#04x}"),
    }
}

/// The binding, readable in the menu.
#[must_use]
pub fn label(b: &Binding) -> String {
    match b {
        Binding::Key { vk } => format!("key {}", key_name(*vk)),
        Binding::Button { device, index } => format!("button {} on {device}", index + 1),
        Binding::Axis {
            device,
            index,
            positive,
        } => {
            format!(
                "axis {} ({}) on {device}",
                index + 1,
                if *positive { "+" } else { "−" }
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(axes: &[f32], buttons: &[bool]) -> PadSnapshot {
        PadSnapshot {
            device: "Radio é".into(),
            axes: axes.to_vec(),
            buttons: buttons.to_vec(),
        }
    }

    #[test]
    fn capture_key_button_axis() {
        assert_eq!(
            capture(&[], &[], &[0x47]),
            Some(Ok(Binding::Key { vk: 0x47 }))
        );
        let rest = [pad(&[-1.0, 0.0], &[false; 4])];
        assert_eq!(capture(&rest, &rest, &[]), None, "nothing moved");
        let button = [pad(&[-1.0, 0.0], &[false, false, false, true])];
        assert_eq!(
            capture(&rest, &button, &[]),
            Some(Ok(Binding::Button {
                device: "Radio é".into(),
                index: 3
            }))
        );
        let axis = [pad(&[1.0, 0.0], &[false; 4])];
        assert_eq!(
            capture(&rest, &axis, &[]),
            Some(Ok(Binding::Axis {
                device: "Radio é".into(),
                index: 0,
                positive: true
            }))
        );
        let noise = [pad(&[-0.5, 0.55], &[false; 4])];
        assert_eq!(capture(&rest, &noise, &[]), None, "under 0.6: noise");
    }

    #[test]
    fn reserved_keys_rejected() {
        for vk in [0x78, 0x79, 0x7A, 0x1B] {
            assert_eq!(
                capture(&[], &[], &[vk]),
                Some(Err(Rejection::Reserved)),
                "{vk:#x}"
            );
        }
    }

    #[test]
    fn absent_device_is_inert() {
        let b = Binding::Button {
            device: "Radio".into(),
            index: 0,
        };
        assert_eq!(active(&b, &[], |_| false), None);
        let mut t = Trigger::default();
        for _ in 0..3 {
            assert_eq!(t.update(&b, active(&b, &[], |_| false), false), None);
        }
    }

    #[test]
    fn switch_position_equals_mode() {
        let b = Binding::Axis {
            device: "Radio é".into(),
            index: 1,
            positive: true,
        };
        let mut t = Trigger::default();
        let at = |v: f32| active(&b, &[pad(&[0.0, v], &[])], |_| false);
        assert_eq!(
            t.update(&b, at(-1.0), false),
            None,
            "first position: nothing"
        );
        assert_eq!(t.update(&b, at(1.0), false), Some(true));
        assert_eq!(t.update(&b, at(1.0), true), None);
        assert_eq!(t.update(&b, at(-1.0), true), Some(false));
        // already on the ground when the switch goes back to "on foot": nothing to do
        assert_eq!(t.update(&b, at(1.0), false), Some(true));
        assert_eq!(t.update(&b, at(-1.0), false), None);
        // button: each press toggles
        let k = Binding::Key { vk: 0x47 };
        let mut t = Trigger::default();
        assert_eq!(t.update(&k, Some(false), false), None);
        assert_eq!(t.update(&k, Some(true), false), Some(true));
        assert_eq!(t.update(&k, Some(false), true), None);
        assert_eq!(t.update(&k, Some(true), true), Some(false));
    }

    #[test]
    fn readable_names() {
        assert_eq!(label(&Binding::Key { vk: 0x47 }), "key G");
        assert_eq!(label(&Binding::Key { vk: 0x75 }), "key F6");
        assert_eq!(
            label(&Binding::Button {
                device: "Radio".into(),
                index: 3
            }),
            "button 4 on Radio"
        );
        assert_eq!(
            label(&Binding::Axis {
                device: "Radio".into(),
                index: 5,
                positive: false
            }),
            "axis 6 (−) on Radio"
        );
    }
}
