// SPDX-License-Identifier: GPL-3.0-or-later
//! The detour of the camera frame publication (`CAM_FRAME_PUBLISH`,
//! notes § 1): it hands the frame to the mod, which writes the drone's
//! camera into it, then the game's function carries on with it. Called about
//! 25 times per second, on varying worker threads.

use std::sync::atomic::AtomicUsize;

use crate::game::camera::FRAME_LEN;
use crate::game::state::{MOD, guarded};

/// Trampoline to the original function.
pub static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// Called by the detour with `rcx` (the frame).
extern "C" fn on_publish(frame: *mut u8) {
    if frame.is_null() {
        return;
    }
    // for the bridge client: the game is still sending frames (lock-free)
    crate::bridge::frame_seen();
    // the character handed back after a flight, even with the mod disabled by a panic
    // SAFETY: game thread.
    unsafe { crate::game::carry::service() };
    // never wait on the game thread
    let Ok(mut state) = MOD.try_lock() else {
        return;
    };
    // SAFETY: `rcx` of the game's function: its camera frame, on the
    // caller's stack, at least 0xa8 bytes (notes § 2).
    let bytes = unsafe { std::slice::from_raw_parts_mut(frame, FRAME_LEN) };
    guarded(&mut state, |m| m.on_frame(bytes));
}

/// The detour: saves the argument registers (integer ones and xmm0-3), calls
/// `on_publish(rcx)`, restores them, then jumps to the trampoline: the
/// game's function receives its arguments intact (and the stack ones in the
/// same places).
#[unsafe(naked)]
pub extern "C" fn detour() {
    core::arch::naked_asm!(
        "sub rsp, 0x88",
        "mov [rsp+0x20], rcx",
        "mov [rsp+0x28], rdx",
        "mov [rsp+0x30], r8",
        "mov [rsp+0x38], r9",
        "movaps [rsp+0x40], xmm0",
        "movaps [rsp+0x50], xmm1",
        "movaps [rsp+0x60], xmm2",
        "movaps [rsp+0x70], xmm3",
        "call {on_publish}",
        "movaps xmm0, [rsp+0x40]",
        "movaps xmm1, [rsp+0x50]",
        "movaps xmm2, [rsp+0x60]",
        "movaps xmm3, [rsp+0x70]",
        "mov rcx, [rsp+0x20]",
        "mov rdx, [rsp+0x28]",
        "mov r8, [rsp+0x30]",
        "mov r9, [rsp+0x38]",
        "add rsp, 0x88",
        "jmp qword ptr [rip + {orig}]",
        on_publish = sym on_publish,
        orig = sym ORIGINAL,
    )
}
