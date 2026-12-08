// SPDX-License-Identifier: GPL-3.0-or-later
//! The loader's exports: one relay for each named function of Windows'
//! `winmm.dll` (`$OUT_DIR/relays.rs`, included by `lib.rs`). Their
//! list is read from this machine's Windows DLL.

use std::path::PathBuf;

/// `(ordinal, name)` of each function exported by a PE32+; `None` for
/// a function exported by ordinal only.
fn exports(file: &[u8]) -> Vec<(u32, Option<String>)> {
    let u16_at = |o: usize| u16::from_le_bytes(file[o..o + 2].try_into().unwrap()) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(file[o..o + 4].try_into().unwrap()) as usize;
    let pe = u32_at(0x3c);
    let sections = u16_at(pe + 6);
    let optional = pe + 24;
    let table = optional + u16_at(pe + 20);
    let offset = |rva: usize| {
        (0..sections)
            .map(|i| table + 40 * i)
            .find_map(|s| {
                let (size, va, raw) = (
                    u32_at(s + 8).max(u32_at(s + 16)),
                    u32_at(s + 12),
                    u32_at(s + 20),
                );
                (va..va + size).contains(&rva).then(|| rva - va + raw)
            })
            .expect("RVA within a section")
    };
    let directory = offset(u32_at(optional + 112));
    let base = u32_at(directory + 16);
    let (functions, names) = (u32_at(directory + 20), u32_at(directory + 24));
    let (function_table, name_table, ordinal_table) = (
        offset(u32_at(directory + 28)),
        offset(u32_at(directory + 32)),
        offset(u32_at(directory + 36)),
    );
    let mut named = vec![None; functions];
    for i in 0..names {
        let at = offset(u32_at(name_table + 4 * i));
        let end = at + file[at..].iter().position(|&b| b == 0).unwrap();
        named[u16_at(ordinal_table + 2 * i)] =
            Some(String::from_utf8(file[at..end].to_vec()).unwrap());
    }
    (0..functions)
        .filter(|&i| u32_at(function_table + 4 * i) != 0)
        .map(|i| ((base + i) as u32, named[i].take()))
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let root =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let dll = root.join("System32").join("winmm.dll");
    let file = std::fs::read(&dll).unwrap_or_else(|e| panic!("{} unreadable: {e}", dll.display()));
    // the named functions (the one exported by ordinal only, internal to
    // Windows, is not relayed)
    let names: Vec<String> = exports(&file)
        .into_iter()
        .filter_map(|(_, name)| name)
        .collect();
    assert!(
        names.len() > 100,
        "{}: only {} exports",
        dll.display(),
        names.len()
    );
    // One relay per function: a jump to its address in Windows'
    // winmm, read at load time (`lib.rs`). link.exe refuses forwarded
    // exports ("forwarders") as soon as an import library is linked, which
    // rustc always does.
    let mut code = format!(
        "/// The relayed functions, in the order of [`RELAYS`].\npub(crate) const NAMES: [&std::ffi::CStr; {n}] = [\n",
        n = names.len()
    );
    for name in &names {
        code += &format!("    c\"{name}\",\n");
    }
    code += &format!(
        "];\n\n/// The address of each function of Windows' winmm.\npub(crate) static RELAYS: [std::sync::atomic::AtomicUsize; {n}] = [const {{ std::sync::atomic::AtomicUsize::new(0) }}; {n}];\n",
        n = names.len()
    );
    for (i, name) in names.iter().enumerate() {
        code += &format!(
            "\n#[unsafe(no_mangle)]\n#[unsafe(naked)]\npub unsafe extern \"system\" fn {name}() {{\n    core::arch::naked_asm!(\"jmp qword ptr [rip + {{t}} + {o}]\", t = sym RELAYS)\n}}\n",
            o = 8 * i
        );
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("relays.rs");
    std::fs::write(&out, code).expect("relays written");
}
