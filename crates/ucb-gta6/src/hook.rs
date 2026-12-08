// SPDX-License-Identifier: GPL-3.0-or-later
//! Function-entry hooks, **all or nothing**: all prologues are checked and
//! all trampolines built before a single byte is written into the game; one
//! mismatch and nothing is touched (design § 6).
//!
//! Home-grown engine, modeled on Darner's `callhook.rs`: the first
//! instructions of the target (at least 5 bytes) are re-encoded by
//! `iced-x86` into a nearby trampoline (within `rel32` reach), followed by a
//! jump to the rest; the target's entry becomes a `jmp rel32` to a relay
//! that jumps to the detour. MinHook was not suitable: its decoder refuses
//! the AVX (VEX) instructions that follow the moved bytes, and the game is
//! full of them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock,
};

/// A hook to install: the targeted function (VA at preferred base), the
/// bytes expected at its entry, the detour, and where to store the address
/// of the trampoline that calls the original.
pub struct HookSpec {
    pub name: &'static str,
    pub preferred_va: u64,
    pub prologue: &'static [u8],
    pub detour: usize,
    pub original: &'static AtomicUsize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HookError {
    /// The game does not have the expected bytes there: another version.
    PrologueMismatch {
        name: &'static str,
        expected: Vec<u8>,
        found: Vec<u8>,
    },
    /// The function entry cannot be moved (unreadable instruction, jump or
    /// return within the first 5 bytes).
    Unsupported { name: &'static str, why: String },
    /// No executable memory within `rel32` reach of the target.
    NoNearMemory { name: &'static str },
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PrologueMismatch {
                name,
                expected,
                found,
            } => write!(
                f,
                "{name}: expected bytes {expected:02x?}, found {found:02x?}"
            ),
            Self::Unsupported { name, why } => write!(f, "{name}: entry cannot be moved ({why})"),
            Self::NoNearMemory { name } => write!(f, "{name}: no nearby memory"),
        }
    }
}

/// Size of a `jmp rel32`.
const JMP_REL32: usize = 5;
/// Size of a `jmp [rip+0]` relay + address.
const RELAY: usize = 14;
/// Space reserved per trampoline (moved instructions + return jump).
const TRAMPOLINE: usize = 64;
/// Size of a trampoline page.
const PAGE: usize = 0x1_0000;

/// Nearby executable pages already allocated: (start, bytes used).
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// `len` executable bytes within ±1.5 GiB of `near`.
fn near_memory(near: usize, len: usize) -> Option<usize> {
    const REACH: usize = 0x6000_0000;
    let mut pages = PAGES.lock().ok()?;
    for (start, used) in pages.iter_mut() {
        if start.abs_diff(near) < REACH && *used + len <= PAGE {
            let at = *start + *used;
            *used += len;
            return Some(at);
        }
    }
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
    };
    let lowest = near.saturating_sub(REACH) & !(PAGE - 1);
    let highest = near.saturating_add(REACH);
    let mut at = near & !(PAGE - 1);
    // first below the target, then above
    for (from, step_down) in [(at, true), (at + PAGE, false)] {
        at = from;
        while at > lowest && at < highest {
            // SAFETY: reservation at a chosen free address; fails otherwise.
            let p = unsafe {
                VirtualAlloc(
                    at as *const _,
                    PAGE,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            } as usize;
            if p != 0 {
                // SAFETY: brand-new page of ours: filled with int3.
                unsafe { std::ptr::write_bytes(p as *mut u8, 0xCC, PAGE) };
                pages.push((p, len));
                return Some(p);
            }
            at = if step_down { at - PAGE } else { at + PAGE };
        }
    }
    None
}

/// The instructions moved out of `target` (at least 5 bytes), and their
/// length. Refuses a return, jump or call that would fall in the moved
/// area.
fn stolen(name: &'static str, target: usize) -> Result<(Vec<Instruction>, usize), HookError> {
    // SAFETY: the target is readable code (checked by the prologue).
    let bytes = unsafe { std::slice::from_raw_parts(target as *const u8, 32) };
    let mut decoder = Decoder::with_ip(64, bytes, target as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    let mut len = 0usize;
    while len < JMP_REL32 {
        let ins = decoder.decode();
        if ins.is_invalid() {
            return Err(HookError::Unsupported {
                name,
                why: format!("unreadable instruction at +{len:#x}"),
            });
        }
        match ins.flow_control() {
            FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => {}
            other => {
                return Err(HookError::Unsupported {
                    name,
                    why: format!("{other:?} at +{len:#x}"),
                });
            }
        }
        len += ins.len();
        out.push(ins);
    }
    debug_assert!(len <= 32);
    Ok((out, len))
}

/// Trampoline ready to write: where, which bytes, where to jump at the entry.
struct Prepared {
    target: usize,
    stolen_len: usize,
    /// `jmp rel32 -> relay` then int3, ready before suspending the threads
    /// (nothing is allocated during the suspension: a suspended thread may
    /// hold the heap lock).
    entry: [u8; 32],
}

fn prepare(spec: &HookSpec, target: usize) -> Result<Prepared, HookError> {
    let (mut instructions, stolen_len) = stolen(spec.name, target)?;
    let name = spec.name;
    let memory = near_memory(target, TRAMPOLINE + RELAY).ok_or(HookError::NoNearMemory { name })?;
    let trampoline = memory;
    let relay = memory + TRAMPOLINE;
    instructions.push(
        Instruction::with_branch(Code::Jmp_rel32_64, (target + stolen_len) as u64).map_err(
            |e| HookError::Unsupported {
                name,
                why: e.to_string(),
            },
        )?,
    );
    let block = InstructionBlock::new(&instructions, trampoline as u64);
    let encoded = BlockEncoder::encode(64, block, BlockEncoderOptions::NONE)
        .map_err(|e| HookError::Unsupported {
            name,
            why: e.to_string(),
        })?
        .code_buffer;
    if encoded.len() > TRAMPOLINE {
        return Err(HookError::Unsupported {
            name,
            why: format!("{}-byte trampoline", encoded.len()),
        });
    }
    // SAFETY: our memory, reserved above, large enough.
    unsafe {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), trampoline as *mut u8, encoded.len());
        let r = relay as *mut u8;
        std::ptr::copy_nonoverlapping([0xFF, 0x25, 0, 0, 0, 0].as_ptr(), r, 6);
        (r.add(6) as *mut u64).write_unaligned(spec.detour as u64);
    }
    spec.original.store(trampoline, Ordering::Release);
    let mut entry = [0xCCu8; 32];
    entry[0] = 0xE9;
    let rel = (relay as i64 - (target + JMP_REL32) as i64) as i32;
    entry[1..5].copy_from_slice(&rel.to_le_bytes());
    Ok(Prepared {
        target,
        stolen_len,
        entry,
    })
}

/// Suspends the process's other threads while the entries are written;
/// resumes them on `drop`.
struct Frozen(Vec<windows_sys::Win32::Foundation::HANDLE>);

impl Frozen {
    fn all_but_me() -> Self {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcessId, GetCurrentThreadId, OpenThread, SuspendThread,
            THREAD_SUSPEND_RESUME,
        };
        let mut handles = Vec::with_capacity(4096);
        // SAFETY: thread snapshot; structures initialized with their size.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap.is_null() || snap as isize == -1 {
                return Self(handles);
            }
            let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut more = Thread32First(snap, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid && entry.th32ThreadID != me {
                    let h = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !h.is_null() {
                        if handles.len() < handles.capacity() && SuspendThread(h) != u32::MAX {
                            handles.push(h);
                        } else {
                            windows_sys::Win32::Foundation::CloseHandle(h);
                        }
                    }
                }
                more = Thread32Next(snap, &mut entry) != 0;
            }
            windows_sys::Win32::Foundation::CloseHandle(snap);
        }
        Self(handles)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        for &h in &self.0 {
            // SAFETY: threads suspended by us.
            unsafe {
                windows_sys::Win32::System::Threading::ResumeThread(h);
                windows_sys::Win32::Foundation::CloseHandle(h);
            }
        }
    }
}

/// Writes the target's prepared entry. Allocates nothing.
fn patch(p: &Prepared) {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    // SAFETY: verified target entry; protection restored afterwards.
    unsafe {
        let mut old = 0u32;
        VirtualProtect(
            p.target as *const _,
            p.stolen_len,
            PAGE_EXECUTE_READWRITE,
            &mut old,
        );
        std::ptr::copy_nonoverlapping(p.entry.as_ptr(), p.target as *mut u8, p.stolen_len);
        VirtualProtect(p.target as *const _, p.stolen_len, old, &mut old);
        windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            p.target as *const _,
            p.stolen_len,
        );
    }
}

/// Checks all prologues, builds all trampolines, then writes all entries at
/// once, with the other threads suspended. `resolve` translates a VA at the
/// preferred base into a real address ([`crate::image::TitleImage::va`]). At
/// the first mismatch, nothing is written into the game.
pub fn install_all(resolve: impl Fn(u64) -> usize, specs: &[HookSpec]) -> Result<(), HookError> {
    let targets: Vec<usize> = specs.iter().map(|s| resolve(s.preferred_va)).collect();
    for (spec, &target) in specs.iter().zip(&targets) {
        // SAFETY: the target is in the game image (or this binary, in tests):
        // its code bytes are readable.
        let found = unsafe { std::slice::from_raw_parts(target as *const u8, spec.prologue.len()) };
        if found != spec.prologue {
            return Err(HookError::PrologueMismatch {
                name: spec.name,
                expected: spec.prologue.to_vec(),
                found: found.to_vec(),
            });
        }
    }
    let mut prepared = Vec::with_capacity(specs.len());
    for (spec, &target) in specs.iter().zip(&targets) {
        match prepare(spec, target) {
            Ok(p) => prepared.push(p),
            Err(e) => {
                for spec in specs {
                    spec.original.store(0, Ordering::Release);
                }
                return Err(e);
            }
        }
    }
    let _frozen = Frozen::all_but_me();
    for p in &prepared {
        patch(p);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[inline(never)]
    extern "C" fn mix_a(x: u64) -> u64 {
        let mut acc = black_box(x);
        for i in 0..black_box(3u64) {
            acc = acc.wrapping_mul(31).wrapping_add(i);
        }
        acc
    }

    #[inline(never)]
    extern "C" fn mix_b(x: u64) -> u64 {
        let mut acc = black_box(x) ^ 0x5555;
        for i in 0..black_box(4u64) {
            acc = acc.wrapping_mul(17).wrapping_add(i);
        }
        acc
    }

    #[inline(never)]
    extern "C" fn mix_c(x: u64) -> u64 {
        let mut acc = black_box(x) ^ 0xAAAA;
        for i in 0..black_box(5u64) {
            acc = acc.wrapping_mul(13).wrapping_add(i);
        }
        acc
    }

    static ORIG_A: AtomicUsize = AtomicUsize::new(0);
    static ORIG_B: AtomicUsize = AtomicUsize::new(0);
    static ORIG_C: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn detour_a(x: u64) -> u64 {
        let original: extern "C" fn(u64) -> u64 =
            unsafe { std::mem::transmute(ORIG_A.load(Ordering::Acquire)) };
        original(x) + 1_000_000
    }

    extern "C" fn detour_b(_x: u64) -> u64 {
        42
    }

    extern "C" fn detour_c(x: u64) -> u64 {
        let original: extern "C" fn(u64) -> u64 =
            unsafe { std::mem::transmute(ORIG_C.load(Ordering::Acquire)) };
        original(x) + 7
    }

    /// The prologue of `camFirstPersonOrFreeCam::Update` (0x143220c70,
    /// build 1.0.2.1), copied into executable memory: it must be hookable
    /// (MinHook refused it: AVX after the moved bytes).
    #[test]
    fn hooks_the_first_person_camera_prologue() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
        };
        let code: Vec<u8> = (0..64)
            .map(|i| {
                u8::from_str_radix(
                    &"56534881ecb8000000c57829b424a0000000c57829ac2490000000c57829a42480000000c578295c2470c57829542460c578294c2450c57829442440c5f8297c"[i * 2..i * 2 + 2],
                    16,
                )
                .unwrap()
            })
            .collect();
        // SAFETY: brand-new page, written before being hooked, never executed.
        let target = unsafe {
            let p = VirtualAlloc(
                std::ptr::null(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            std::ptr::write_bytes(p, 0xCC, 0x1000);
            std::ptr::copy_nonoverlapping(code.as_ptr(), p.add(0x100), code.len());
            p.add(0x100) as usize
        };
        static ORIG_T: AtomicUsize = AtomicUsize::new(0);
        let specs = [HookSpec {
            name: "first_person_copy",
            preferred_va: target as u64,
            prologue: Box::leak(code[..9].to_vec().into_boxed_slice()),
            detour: detour_b as extern "C" fn(u64) -> u64 as usize,
            original: &ORIG_T,
        }];
        install_all(|va| va as usize, &specs).expect("prologue hooked");
    }

    fn prologue_of(f: usize) -> &'static [u8] {
        // SAFETY: the code of a function of this binary is readable.
        let bytes = unsafe { std::slice::from_raw_parts(f as *const u8, 8) };
        Box::leak(bytes.to_vec().into_boxed_slice())
    }

    #[test]
    fn install_all_refuses_on_mismatch() {
        let a = mix_a as extern "C" fn(u64) -> u64 as usize;
        let b = mix_b as extern "C" fn(u64) -> u64 as usize;
        let before = mix_a(black_box(5));
        let mut wrong = prologue_of(b).to_vec();
        wrong[0] ^= 0xFF;
        let specs = [
            HookSpec {
                name: "mix_a",
                preferred_va: a as u64,
                prologue: prologue_of(a),
                detour: detour_a as extern "C" fn(u64) -> u64 as usize,
                original: &ORIG_A,
            },
            HookSpec {
                name: "mix_b",
                preferred_va: b as u64,
                prologue: Box::leak(wrong.into_boxed_slice()),
                detour: detour_b as extern "C" fn(u64) -> u64 as usize,
                original: &ORIG_B,
            },
        ];
        let result = install_all(|va| va as usize, &specs);
        match result {
            Err(HookError::PrologueMismatch { name, .. }) => assert_eq!(name, "mix_b"),
            other => panic!("expected PrologueMismatch, got {other:?}"),
        }
        // nothing was installed: mix_a still returns its original value
        assert_eq!(mix_a(black_box(5)), before);
        assert_eq!(ORIG_A.load(Ordering::Acquire), 0);
    }

    #[test]
    fn install_all_hooks() {
        let c = mix_c as extern "C" fn(u64) -> u64 as usize;
        let before = mix_c(black_box(9));
        let specs = [HookSpec {
            name: "mix_c",
            preferred_va: c as u64,
            prologue: prologue_of(c),
            detour: detour_c as extern "C" fn(u64) -> u64 as usize,
            original: &ORIG_C,
        }];
        install_all(|va| va as usize, &specs).expect("hooks installed");
        assert_ne!(ORIG_C.load(Ordering::Acquire), 0);
        // the call goes through the detour, which calls the original
        assert_eq!(mix_c(black_box(9)), before + 7);
    }
}
