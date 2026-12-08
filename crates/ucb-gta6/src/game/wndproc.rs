// SPDX-License-Identifier: GPL-3.0-or-later
//! The mouse and keyboard of the F11 menu: the game window's procedure is
//! subclassed (`SetWindowLongPtrW(GWLP_WNDPROC)`); with the menu open, the
//! mod's procedure keeps the mouse and keyboard messages for the menu
//! (Darner no longer sees them), shows the cursor and frees it; with the
//! menu closed, everything goes to Darner's procedure unchanged.
//!
//! The window is the one of the game's swap chain (remembered by
//! `overlay::present` at its creation), and its root window if that is a
//! different one.

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// Message from the mod to its own procedure: the menu opens (`wparam` = 1)
/// or closes (0); the cursor is set on the window's thread.
const WM_GATE: u32 = wm::WM_APP + 0x2F9A;

/// An input seen with the menu open, as a fraction of the client area (0 to 1).
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Move([f32; 2]),
    Button {
        at: [f32; 2],
        button: egui::PointerButton,
        pressed: bool,
    },
    /// In notches (120 = one notch).
    Wheel(f32),
    Key {
        key: egui::Key,
        pressed: bool,
    },
    Text(String),
    /// Escape pressed: close the menu.
    Escape,
    /// An event made by the mod (gamepad navigation), passed to the menu as is.
    Event(egui::Event),
}

/// (window, previous procedure).
static PREV: Mutex<Vec<(usize, isize)>> = Mutex::new(Vec::new());
static INPUTS: Mutex<Vec<Input>> = Mutex::new(Vec::new());
/// How many `ShowCursor(TRUE)` calls the mod made to show the cursor.
static SHOWN: AtomicI32 = AtomicI32::new(0);
/// Last pointer position (two `f32`).
static POINTER: AtomicU64 = AtomicU64::new(0);

/// Subclasses the window `hwnd` (and its root). Returns `false` if it was
/// already done or impossible.
pub fn install(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    // SAFETY: window of this process; the replaced procedure is kept and
    // called for everything the mod does not take.
    unsafe {
        let root = wm::GetAncestor(hwnd as HWND, wm::GA_ROOT) as usize;
        let mut done = false;
        for w in [hwnd, root] {
            if w == 0
                || PREV
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .any(|(h, _)| *h == w)
            {
                continue;
            }
            let prev = wm::SetWindowLongPtrW(
                w as HWND,
                wm::GWLP_WNDPROC,
                proc as *const () as usize as isize,
            );
            if prev != 0 {
                PREV.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((w, prev));
                tracing::info!("game window {w:#x}: mouse and keyboard read for the menu");
                done = true;
            }
        }
        done
    }
}

/// The game's top-level window, once its procedure is subclassed.
#[must_use]
pub fn window() -> Option<isize> {
    PREV.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last()
        .and_then(|(h, _)| isize::try_from(*h).ok())
}

/// The menu opens or closes: the cursor follows (on the window's thread).
pub fn notify(open: bool) {
    let first = PREV
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .first()
        .map(|(h, _)| *h);
    if let Some(h) = first {
        // SAFETY: live window of this process; message of our own.
        unsafe { wm::PostMessageW(h as HWND, WM_GATE, WPARAM::from(open), 0) };
    }
    if !open {
        INPUTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// The inputs received since the last call, and the pointer position.
#[must_use]
pub fn take() -> (Vec<Input>, [f32; 2]) {
    let inputs = std::mem::take(&mut *INPUTS.lock().unwrap_or_else(PoisonError::into_inner));
    let v = POINTER.load(Ordering::Relaxed);
    (
        inputs,
        [f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32)],
    )
}

fn push(input: Input) {
    let mut inputs = INPUTS.lock().unwrap_or_else(PoisonError::into_inner);
    // a lost game frame must not keep everything
    if inputs.len() < 512 {
        inputs.push(input);
    }
}

/// Position of the message as a fraction of the client area.
fn at(hwnd: HWND, lparam: LPARAM) -> [f32; 2] {
    let (x, y) = (
        f32::from(lparam as u16 as i16),
        f32::from((lparam >> 16) as u16 as i16),
    );
    let mut rect = RECT::default();
    // SAFETY: live window, output is ours.
    let ok = unsafe { wm::GetClientRect(hwnd, &mut rect) } != 0;
    let (w, h) = (
        (rect.right - rect.left).max(1) as f32,
        (rect.bottom - rect.top).max(1) as f32,
    );
    let p = if ok { [x / w, y / h] } else { [0.5, 0.5] };
    POINTER.store(
        (u64::from(p[0].to_bits()) << 32) | u64::from(p[1].to_bits()),
        Ordering::Relaxed,
    );
    p
}

/// A keyboard key for egui (those the menu uses).
#[must_use]
pub fn key_of(vk: u32) -> Option<egui::Key> {
    use egui::Key;
    Some(match vk {
        0x08 => Key::Backspace,
        0x09 => Key::Tab,
        0x0D => Key::Enter,
        0x20 => Key::Space,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0x23 => Key::End,
        0x24 => Key::Home,
        0x25 => Key::ArrowLeft,
        0x26 => Key::ArrowUp,
        0x27 => Key::ArrowRight,
        0x28 => Key::ArrowDown,
        0x2E => Key::Delete,
        0x41 => Key::A,
        0x43 => Key::C,
        0x56 => Key::V,
        0x58 => Key::X,
        0x5A => Key::Z,
        _ => return None,
    })
}

/// Shows the cursor and frees it (menu open), or restores the previous state.
fn cursor(open: bool) {
    // SAFETY: calls on the window's thread; the mod's `ShowCursor` calls are
    // counted and undone on closing, Darner's balance stays its own.
    unsafe {
        if open {
            wm::ClipCursor(std::ptr::null());
            let mut shown = 0;
            while wm::ShowCursor(1) < 0 && shown < 16 {
                shown += 1;
            }
            // the last call counted too
            SHOWN.fetch_add(shown + 1, Ordering::Relaxed);
            wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW));
        } else {
            for _ in 0..SHOWN.swap(0, Ordering::Relaxed) {
                wm::ShowCursor(0);
            }
        }
    }
}

fn prev_of(hwnd: HWND) -> isize {
    PREV.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(h, _)| *h == hwnd as usize)
        .map_or(0, |(_, p)| *p)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let prev = prev_of(hwnd);
    let pass = || {
        // SAFETY: the previous procedure, same arguments; `transmute` of a
        // non-zero `isize` into a window procedure pointer.
        unsafe {
            if prev == 0 {
                wm::DefWindowProcW(hwnd, msg, wparam, lparam)
            } else {
                wm::CallWindowProcW(
                    std::mem::transmute::<isize, wm::WNDPROC>(prev),
                    hwnd,
                    msg,
                    wparam,
                    lparam,
                )
            }
        }
    };
    if msg == WM_GATE {
        cursor(wparam != 0);
        return 0;
    }
    if !crate::game::input_gate::is_open() {
        if crate::game::input_gate::is_flying() && hidden_in_flight(msg) {
            // SAFETY: default handling (frees the message data).
            return unsafe { wm::DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        return pass();
    }
    let button = |b, pressed| {
        push(Input::Button {
            at: at(hwnd, lparam),
            button: b,
            pressed,
        });
        0
    };
    match msg {
        wm::WM_MOUSEMOVE => {
            push(Input::Move(at(hwnd, lparam)));
            0
        }
        wm::WM_LBUTTONDOWN | wm::WM_LBUTTONDBLCLK => button(egui::PointerButton::Primary, true),
        wm::WM_LBUTTONUP => button(egui::PointerButton::Primary, false),
        wm::WM_RBUTTONDOWN | wm::WM_RBUTTONDBLCLK => button(egui::PointerButton::Secondary, true),
        wm::WM_RBUTTONUP => button(egui::PointerButton::Secondary, false),
        wm::WM_MBUTTONDOWN | wm::WM_MBUTTONDBLCLK => button(egui::PointerButton::Middle, true),
        wm::WM_MBUTTONUP => button(egui::PointerButton::Middle, false),
        wm::WM_XBUTTONDOWN | wm::WM_XBUTTONUP | wm::WM_XBUTTONDBLCLK => 1,
        wm::WM_MOUSEWHEEL => {
            push(Input::Wheel(
                f32::from((wparam >> 16) as u16 as i16) / 120.0,
            ));
            0
        }
        wm::WM_KEYDOWN | wm::WM_KEYUP => {
            let pressed = msg == wm::WM_KEYDOWN;
            if wparam == 0x1B {
                if pressed && lparam & (1 << 30) == 0 {
                    push(Input::Escape);
                }
            } else if let Some(key) = key_of(wparam as u32) {
                push(Input::Key { key, pressed });
            }
            0
        }
        wm::WM_CHAR => {
            if let Some(c) = char::from_u32(wparam as u32).filter(|c| !c.is_control()) {
                push(Input::Text(c.to_string()));
            }
            0
        }
        wm::WM_SETCURSOR if (lparam & 0xFFFF) as u32 == wm::HTCLIENT => {
            // SAFETY: shared system cursor.
            unsafe { wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW)) };
            1
        }
        // raw mouse movement: not for the game
        // SAFETY: default handling (frees the message data).
        wm::WM_INPUT => unsafe { wm::DefWindowProcW(hwnd, msg, wparam, lparam) },
        _ => pass(),
    }
}

/// Messages the game does not receive in flight: raw mouse movement and the
/// mouse wheel (keys and buttons go through `GetAsyncKeyState`, filtered by
/// `input_gate`).
fn hidden_in_flight(msg: u32) -> bool {
    matches!(msg, wm::WM_INPUT | wm::WM_MOUSEWHEEL | wm::WM_MOUSEHWHEEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In flight, mouse movement and the wheel do not go to the game; the
    /// rest (keyboard, window) passes.
    #[test]
    fn flight_keeps_the_mouse_from_the_game() {
        assert!(hidden_in_flight(wm::WM_INPUT));
        assert!(hidden_in_flight(wm::WM_MOUSEWHEEL));
        assert!(!hidden_in_flight(wm::WM_KEYDOWN));
        assert!(!hidden_in_flight(wm::WM_ACTIVATE));
    }

    #[test]
    fn keys_for_the_menu() {
        assert_eq!(key_of(0x0D), Some(egui::Key::Enter));
        assert_eq!(key_of(0x25), Some(egui::Key::ArrowLeft));
        assert_eq!(key_of(0x7A), None, "F11: read by the mod, not by egui");
    }
}
