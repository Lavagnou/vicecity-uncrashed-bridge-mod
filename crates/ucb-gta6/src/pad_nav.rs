// SPDX-License-Identifier: GPL-3.0-or-later
//! The F11 menu with an Xbox or PlayStation gamepad (SDL's gamepad layout, the same for both):
//! the D-pad or left stick moves between controls, South (A / Cross) activates, East (B /
//! Circle) closes, the shoulder buttons change tab. Only F11 opens it: both sticks pressed
//! together, an earlier shortcut, is a combination the game uses all the time. Radios are not
//! used here: they fly, they do not browse menus.

/// SDL3 `SDL_GamepadButton` values used here.
pub mod button {
    pub const SOUTH: usize = 0;
    pub const EAST: usize = 1;
    pub const LEFT_SHOULDER: usize = 9;
    pub const RIGHT_SHOULDER: usize = 10;
    pub const DPAD_UP: usize = 11;
    pub const DPAD_DOWN: usize = 12;
    pub const DPAD_LEFT: usize = 13;
    pub const DPAD_RIGHT: usize = 14;
    /// Buttons read.
    pub const COUNT: usize = 15;
}

/// One gamepad at one instant, in SDL's gamepad layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gamepad {
    pub buttons: [bool; button::COUNT],
    /// Left stick, −1..1; `y` positive down (SDL).
    pub left: [f32; 2],
}

/// What the gamepad asks of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Activate,
    Back,
    PrevTab,
    NextTab,
}

const ALL: [Nav; 8] = [
    Nav::Up,
    Nav::Down,
    Nav::Left,
    Nav::Right,
    Nav::Activate,
    Nav::Back,
    Nav::PrevTab,
    Nav::NextTab,
];

/// Stick travel that counts as a direction.
const STICK: f32 = 0.6;
/// A held direction repeats after this long (ms)…
const REPEAT_AFTER_MS: u64 = 400;
/// …then this often (ms).
const REPEAT_EVERY_MS: u64 = 120;

fn wanted(pads: &[Gamepad], nav: Nav) -> bool {
    use button::*;
    pads.iter().any(|p| {
        let b = |i: usize| p.buttons[i];
        match nav {
            Nav::Up => b(DPAD_UP) || p.left[1] < -STICK,
            Nav::Down => b(DPAD_DOWN) || p.left[1] > STICK,
            Nav::Left => b(DPAD_LEFT) || p.left[0] < -STICK,
            Nav::Right => b(DPAD_RIGHT) || p.left[0] > STICK,
            Nav::Activate => b(SOUTH),
            Nav::Back => b(EAST),
            Nav::PrevTab => b(LEFT_SHOULDER),
            Nav::NextTab => b(RIGHT_SHOULDER),
        }
    })
}

fn repeats(nav: Nav) -> bool {
    matches!(nav, Nav::Up | Nav::Down | Nav::Left | Nav::Right)
}

/// Turns gamepad states into menu requests: a press gives one, a held direction repeats.
#[derive(Debug, Default)]
pub struct PadNav {
    /// For each of [`ALL`]: when the next repeat is due, while held.
    held: [Option<u64>; 9],
}

impl PadNav {
    pub fn update(&mut self, pads: &[Gamepad], now_ms: u64) -> Vec<Nav> {
        let mut out = Vec::new();
        for (i, nav) in ALL.into_iter().enumerate() {
            match (wanted(pads, nav), self.held[i]) {
                (false, _) => self.held[i] = None,
                (true, None) => {
                    out.push(nav);
                    self.held[i] = Some(now_ms + REPEAT_AFTER_MS);
                }
                (true, Some(due)) if repeats(nav) && now_ms >= due => {
                    out.push(nav);
                    self.held[i] = Some(now_ms + REPEAT_EVERY_MS);
                }
                (true, Some(_)) => {}
            }
        }
        out
    }

    /// `nav`'s button is still down.
    #[must_use]
    pub fn held(&self, nav: Nav) -> bool {
        ALL.iter()
            .position(|n| *n == nav)
            .is_some_and(|i| self.held[i].is_some())
    }

    /// Forgets what is held: a button already down when this starts again gives nothing.
    pub fn hold_all(&mut self, pads: &[Gamepad]) {
        for (i, nav) in ALL.into_iter().enumerate() {
            self.held[i] = wanted(pads, nav).then_some(u64::MAX);
        }
    }
}

/// The egui keys for a move or activation: Up / Down go through the controls in order
/// (Shift+Tab / Tab: never trapped by a slider), Left / Right change a slider or move aside,
/// Activate presses Enter on the focused control.
#[must_use]
pub fn key_events(nav: Nav) -> Vec<egui::Event> {
    let (key, shift) = match nav {
        Nav::Up => (egui::Key::Tab, true),
        Nav::Down => (egui::Key::Tab, false),
        Nav::Left => (egui::Key::ArrowLeft, false),
        Nav::Right => (egui::Key::ArrowRight, false),
        Nav::Activate => (egui::Key::Enter, false),
        _ => return Vec::new(),
    };
    let modifiers = egui::Modifiers {
        shift,
        ..egui::Modifiers::default()
    };
    [true, false]
        .map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(pressed: &[usize]) -> Gamepad {
        let mut p = Gamepad::default();
        for &b in pressed {
            p.buttons[b] = true;
        }
        p
    }

    #[test]
    fn a_press_gives_one_request() {
        let mut n = PadNav::default();
        assert_eq!(n.update(&[pad(&[button::SOUTH])], 0), [Nav::Activate]);
        assert_eq!(n.update(&[pad(&[button::SOUTH])], 1000), [], "held: once");
        assert_eq!(n.update(&[pad(&[])], 1100), []);
        assert_eq!(n.update(&[pad(&[button::EAST])], 1200), [Nav::Back]);
    }

    #[test]
    fn a_held_direction_repeats() {
        let mut n = PadNav::default();
        let down = [pad(&[button::DPAD_DOWN])];
        assert_eq!(n.update(&down, 0), [Nav::Down]);
        assert_eq!(n.update(&down, 300), []);
        assert_eq!(n.update(&down, 400), [Nav::Down]);
        assert_eq!(n.update(&down, 450), []);
        assert_eq!(n.update(&down, 520), [Nav::Down]);
    }

    #[test]
    fn left_stick_moves_too() {
        let mut n = PadNav::default();
        let up = Gamepad {
            left: [0.0, -0.9],
            ..Gamepad::default()
        };
        assert_eq!(n.update(&[up], 0), [Nav::Up]);
        let slight = Gamepad {
            left: [0.3, 0.3],
            ..Gamepad::default()
        };
        assert_eq!(n.update(&[slight], 100), [], "a resting stick does nothing");
    }

    /// Both sticks pressed is a combination the game uses all the time: only F11 opens the
    /// menu, the gamepad only moves in it.
    #[test]
    fn both_sticks_pressed_do_nothing() {
        let mut n = PadNav::default();
        // SDL's left and right stick buttons
        let both = pad(&[7, 8]);
        assert_eq!(n.update(&[both], 50), []);
    }

    #[test]
    fn shoulders_change_tab_on_any_gamepad() {
        let mut n = PadNav::default();
        let pads = [pad(&[]), pad(&[button::RIGHT_SHOULDER])];
        assert_eq!(n.update(&pads, 0), [Nav::NextTab]);
    }

    #[test]
    fn held_buttons_ignored_after_hold_all() {
        let mut n = PadNav::default();
        let a = [pad(&[button::SOUTH])];
        n.hold_all(&a);
        assert_eq!(n.update(&a, 0), [], "already down");
        assert_eq!(n.update(&[pad(&[])], 10), []);
        assert_eq!(n.update(&a, 20), [Nav::Activate]);
    }

    /// While the button that closed the menu is still down, the game must not see it.
    #[test]
    fn held_until_released() {
        let mut n = PadNav::default();
        assert!(!n.held(Nav::Back));
        let moving = Gamepad {
            left: [0.0, -0.9],
            ..pad(&[button::EAST])
        };
        n.update(&[moving], 0);
        assert!(n.held(Nav::Back));
        let still_moving = Gamepad {
            left: [0.0, -0.9],
            ..pad(&[])
        };
        n.update(&[still_moving], 20);
        assert!(
            !n.held(Nav::Back),
            "the stick moving the character does not count"
        );
    }

    #[test]
    fn moves_become_keys() {
        let tab_back = key_events(Nav::Up);
        assert_eq!(tab_back.len(), 2, "pressed then released");
        assert!(matches!(
            tab_back[0],
            egui::Event::Key {
                key: egui::Key::Tab,
                pressed: true,
                modifiers: egui::Modifiers { shift: true, .. },
                ..
            }
        ));
        assert!(
            key_events(Nav::Back).is_empty(),
            "handled by the menu itself"
        );
    }
}
