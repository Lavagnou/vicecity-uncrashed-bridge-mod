// SPDX-License-Identifier: GPL-3.0-or-later
//! The display pass shaders, compiled at launch by `d3dcompiler_47.dll`
//! (shipped with Windows): nothing to install.

use std::ffi::c_void;

/// The Uncrashed lens (`shaders/lens.hlsl`) and the analog look (`shaders/analog.hlsl`), one pass;
/// the signal screen's static (`shaders/signal.hlsl`, entry point `ps_signal`), another.
pub const LENS: &str = concat!(
    include_str!("../../shaders/lens.hlsl"),
    include_str!("../../shaders/analog.hlsl"),
    include_str!("../../shaders/signal.hlsl")
);
/// The egui meshes of the OSD (`shaders/osd.hlsl`).
pub const OSD: &str = include_str!("../../shaders/osd.hlsl");
/// Uncrashed's own OSD image (`shaders/image.hlsl`).
pub const IMAGE: &str = include_str!("../../shaders/image.hlsl");

/// The compiled code of a shader.
pub struct Bytecode(pub Vec<u8>);

/// A function of a system DLL, loaded if the process does not have it.
pub fn system_fn(dll: &str, name: &std::ffi::CStr) -> Result<*const c_void, String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    let wide: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
    // SAFETY: zero-terminated strings; the module is never freed.
    unsafe {
        let mut module = GetModuleHandleW(wide.as_ptr());
        if module.is_null() {
            module = LoadLibraryW(wide.as_ptr());
        }
        if module.is_null() {
            return Err(format!("{dll} not found"));
        }
        GetProcAddress(module, name.as_ptr().cast())
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{name:?} missing from {dll}"))
    }
}

type Compile = unsafe extern "system" fn(
    *const c_void,
    usize,
    *const u8,
    *const c_void,
    *mut c_void,
    *const u8,
    *const u8,
    u32,
    u32,
    *mut *mut c_void,
    *mut *mut c_void,
) -> i32;

/// The contents of an `ID3DBlob` (raw pointer), then its release.
///
/// # Safety
/// `blob` is null or a live `ID3DBlob` of which the caller owns a reference.
unsafe fn take_blob(blob: *mut c_void) -> Vec<u8> {
    if blob.is_null() {
        return Vec::new();
    }
    // vtable : QueryInterface, AddRef, Release, GetBufferPointer, GetBufferSize
    // SAFETY: caller's contract; COM layout of ID3DBlob.
    unsafe {
        let vtable = *(blob as *const *const usize);
        let pointer: unsafe extern "system" fn(*mut c_void) -> *const u8 =
            std::mem::transmute(*vtable.add(3));
        let size: unsafe extern "system" fn(*mut c_void) -> usize =
            std::mem::transmute(*vtable.add(4));
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtable.add(2));
        let bytes = std::slice::from_raw_parts(pointer(blob), size(blob)).to_vec();
        release(blob);
        bytes
    }
}

/// Compiles the entry point `entry` of `source` for `target` (`vs_5_0`,
/// `ps_5_0`).
pub fn compile(
    source: &str,
    name: &std::ffi::CStr,
    entry: &std::ffi::CStr,
    target: &std::ffi::CStr,
) -> Result<Bytecode, String> {
    // SAFETY: D3DCompile a cette signature.
    let compile: Compile =
        unsafe { std::mem::transmute(system_fn("d3dcompiler_47.dll", c"D3DCompile")?) };
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the source and names live for the call; outputs are valid.
    let hr = unsafe {
        compile(
            source.as_ptr().cast(),
            source.len(),
            name.as_ptr().cast(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry.as_ptr().cast(),
            target.as_ptr().cast(),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &raw mut code,
            &raw mut errors,
        )
    };
    // SAFETY: blobs returned by D3DCompile (or null).
    let (code, errors) = unsafe { (take_blob(code), take_blob(errors)) };
    if hr < 0 || code.is_empty() {
        return Err(format!(
            "{name:?} {entry:?}: {hr:#x} {}",
            String::from_utf8_lossy(&errors).trim_end_matches('\0')
        ));
    }
    Ok(Bytecode(code))
}

/// The shaders of the pass.
pub struct Shaders {
    pub lens_vs: Bytecode,
    pub lens_ps: Bytecode,
    pub osd_vs: Bytecode,
    pub osd_ps: Bytecode,
    pub image_vs: Bytecode,
    pub image_ps: Bytecode,
    pub signal_ps: Bytecode,
}

pub fn compile_all() -> Result<Shaders, String> {
    Ok(Shaders {
        lens_vs: compile(LENS, c"lens.hlsl", c"vs_main", c"vs_5_0")?,
        lens_ps: compile(LENS, c"lens.hlsl", c"ps_main", c"ps_5_0")?,
        osd_vs: compile(OSD, c"osd.hlsl", c"vs_main", c"vs_5_0")?,
        osd_ps: compile(OSD, c"osd.hlsl", c"ps_main", c"ps_5_0")?,
        image_vs: compile(IMAGE, c"image.hlsl", c"vs_main", c"vs_5_0")?,
        image_ps: compile(IMAGE, c"image.hlsl", c"ps_main", c"ps_5_0")?,
        signal_ps: compile(LENS, c"signal.hlsl", c"ps_signal", c"ps_5_0")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_compile() {
        let shaders = compile_all().unwrap();
        for code in [
            &shaders.lens_vs,
            &shaders.lens_ps,
            &shaders.osd_vs,
            &shaders.osd_ps,
            &shaders.image_vs,
            &shaders.image_ps,
            &shaders.signal_ps,
        ] {
            // "DXBC" header of a compiled shader
            assert_eq!(&code.0[..4], b"DXBC");
        }
    }

    #[test]
    fn a_broken_shader_says_why() {
        let err = compile(
            "float4 ps_main() : SV_Target { return oops; }",
            c"x.hlsl",
            c"ps_main",
            c"ps_5_0",
        )
        .err()
        .unwrap();
        assert!(err.contains("oops"), "{err}");
    }
}
