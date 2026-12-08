// SPDX-License-Identifier: GPL-3.0-or-later
//! Calling a `UFunction` through `UObject::ProcessEvent`.

use super::mem;
use super::reflect::{UObjectPtr, Ue};

type ProcessEvent = unsafe extern "system" fn(*mut u8, *mut u8, *mut u8);

/// Calls `func` on `obj` with the parameter buffer `params` (outputs written into it). Returns
/// `false` without calling anything if the virtual table is unreadable.
///
/// # Safety
/// Call on the game thread; `params` must be at least `PropertiesSize` of `func` bytes long
/// and hold valid input parameters.
pub unsafe fn process_event(ue: &Ue, obj: UObjectPtr, func: UObjectPtr, params: *mut u8) -> bool {
    // a destroyed object sometimes keeps its class, never its slot in the object array
    if !ue.is_live(obj) {
        crate::log!("call refused: object {:#x} destroyed", obj.0);
        return false;
    }
    let Some(vtable) = mem::ptr(obj.0) else {
        return false;
    };
    let Some(entry) = mem::ptr(vtable + 8 * ue.layout().vt_process_event) else {
        return false;
    };
    // SAFETY: virtual table entry of a `UObject`: `ProcessEvent(this, func, params)`.
    unsafe {
        let f: ProcessEvent = std::mem::transmute::<usize, ProcessEvent>(entry);
        f(obj.0 as *mut u8, func.0 as *mut u8, params);
    }
    true
}

/// A prepared call: parameter buffer of the right size, filled by name.
pub struct Call<'a> {
    ue: &'a Ue,
    func: UObjectPtr,
    buf: Vec<Align16>,
}

/// Buffer aligned to 16 bytes (`FTransform`s require it).
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Align16([u8; 16]);

/// Unreal's `TArray<T>` seen from the outside: data, count, capacity. Arrays passed as a
/// parameter point into the bridge's memory, which keeps them alive during the call.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct TArrayRaw {
    pub data: usize,
    pub num: i32,
    pub max: i32,
}

impl TArrayRaw {
    pub fn of<T>(v: &[T]) -> TArrayRaw {
        if v.is_empty() {
            return TArrayRaw::default();
        }
        TArrayRaw {
            data: v.as_ptr() as usize,
            num: v.len() as i32,
            max: v.len() as i32,
        }
    }
}

/// NUL-terminated UTF-16 text, to pass as an `FString` through `TArrayRaw::of`.
pub fn fstring(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// UE 4's `FTransform`: XYZW rotation, translation, scale (each on 16 bytes).
#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct FTransform {
    pub rotation: [f32; 4],
    pub translation: [f32; 4],
    pub scale: [f32; 4],
}

impl FTransform {
    pub fn new(pos: [f32; 3], rot_xyzw: [f32; 4]) -> FTransform {
        FTransform {
            rotation: rot_xyzw,
            translation: [pos[0], pos[1], pos[2], 0.],
            scale: [1., 1., 1., 0.],
        }
    }

    pub const IDENTITY: FTransform = FTransform {
        rotation: [0., 0., 0., 1.],
        translation: [0.; 4],
        scale: [1., 1., 1., 0.],
    };
}

impl<'a> Call<'a> {
    /// Function `name` of `class` (or of a parent), with a zeroed parameter buffer.
    pub fn new(ue: &'a Ue, class: UObjectPtr, name: &str) -> Option<Call<'a>> {
        let func = ue.find_function(class, name)?;
        let size = ue.params_size(func)?;
        Some(Call {
            ue,
            func,
            buf: vec![Align16([0; 16]); size.div_ceil(16).max(1)],
        })
    }

    fn slot(&self, param: &str, len: usize) -> Option<usize> {
        let off = self.ue.property_offset(self.func, param)?;
        (off + len <= self.buf.len() * 16).then_some(off)
    }

    /// Writes parameter `param` (absent: logged, buffer unchanged).
    /// The function called.
    #[must_use]
    pub fn function(&self) -> UObjectPtr {
        self.func
    }

    pub fn set<T: Copy>(&mut self, param: &str, v: T) -> &mut Self {
        if let Some(off) = self.slot(param, size_of::<T>()) {
            // SAFETY: `off + size_of::<T>()` is within the buffer (checked by `slot`).
            unsafe { (self.buf.as_mut_ptr().cast::<u8>().add(off) as *mut T).write_unaligned(v) };
        } else {
            crate::log!("parameter not found: {param}");
        }
        self
    }

    /// Reads the parameter (or the return value, `ReturnValue`) after the call.
    pub fn get<T: Copy>(&self, param: &str) -> Option<T> {
        let off = self.slot(param, size_of::<T>())?;
        // SAFETY: within the buffer (checked by `slot`).
        Some(unsafe { (self.buf.as_ptr().cast::<u8>().add(off) as *const T).read_unaligned() })
    }

    /// Writes parameter `param` from its raw bytes, which must be exactly its size (a struct
    /// copied from another call); otherwise logged, buffer unchanged.
    pub fn set_bytes(&mut self, param: &str, bytes: &[u8]) -> &mut Self {
        let size = self.ue.property_size(self.func, param);
        match self.slot(param, bytes.len()) {
            Some(off) if size == Some(bytes.len()) => {
                let buf = self.buf.as_mut_ptr().cast::<u8>();
                // SAFETY: `off + bytes.len()` is within the buffer (checked by `slot`).
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.add(off), bytes.len()) };
            }
            _ => crate::log!("parameter not found or of another size: {param}"),
        }
        self
    }

    /// The raw bytes of parameter `param` (or `ReturnValue`), at its size.
    pub fn get_bytes(&self, param: &str) -> Option<Vec<u8>> {
        let size = self.ue.property_size(self.func, param)?;
        let off = self.slot(param, size)?;
        let buf = self.buf.as_ptr().cast::<u8>();
        // SAFETY: within the buffer (checked by `slot`).
        Some(unsafe { std::slice::from_raw_parts(buf.add(off), size) }.to_vec())
    }

    /// Calls the function on `obj` (for a static function: the default object of its class).
    ///
    /// # Safety
    /// On the game thread; the parameters written must be valid for the function.
    pub unsafe fn invoke(&mut self, obj: UObjectPtr) -> bool {
        // SAFETY: buffer of at least `PropertiesSize` bytes; caller's contract.
        unsafe { process_event(self.ue, obj, self.func, self.buf.as_mut_ptr().cast()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ue::fake::Fake;
    use crate::ue::layout::{BUILD_26145167, UE427};
    use crate::ue::reflect::{UObjectPtr, Ue};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEEN: [AtomicUsize; 3] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];

    unsafe extern "system" fn fake_process_event(obj: *mut u8, func: *mut u8, params: *mut u8) {
        SEEN[0].store(obj as usize, Ordering::SeqCst);
        SEEN[1].store(func as usize, Ordering::SeqCst);
        SEEN[2].store(params as usize, Ordering::SeqCst);
    }

    #[test]
    fn process_event_calls_entry_68() {
        let mut f = Fake::new();
        let vtable = f.alloc(8 * 100);
        f.put::<usize>(
            vtable + 8 * UE427.vt_process_event,
            fake_process_event as *const () as usize,
        );
        let obj = f.alloc(0x60);
        f.put::<usize>(obj, vtable);
        let func = f.alloc(0x60);
        let mut params = [0u8; 16];
        let arr = f.object_array(&[obj]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        // SAFETY: fake object whose virtual table entry 68 is `fake_process_event`.
        let called =
            unsafe { process_event(&ue, UObjectPtr(obj), UObjectPtr(func), params.as_mut_ptr()) };
        assert!(called);
        assert_eq!(SEEN[0].load(Ordering::SeqCst), obj);
        assert_eq!(SEEN[1].load(Ordering::SeqCst), func);
        assert_eq!(SEEN[2].load(Ordering::SeqCst), params.as_ptr() as usize);

        // destroyed object (absent from the object array): never called
        let dead = f.alloc(0x60);
        f.put::<usize>(dead, vtable);
        SEEN[0].store(0, Ordering::SeqCst);
        // SAFETY: the call must be refused before any read of the virtual table.
        let called =
            unsafe { process_event(&ue, UObjectPtr(dead), UObjectPtr(func), params.as_mut_ptr()) };
        assert!(!called);
        assert_eq!(
            SEEN[0].load(Ordering::SeqCst),
            0,
            "ProcessEvent never called on a dead object"
        );
    }

    /// A struct parameter copied whole between two calls, at the size reflection gives.
    #[test]
    fn struct_parameter_as_bytes() {
        let mut f = Fake::new();
        let class = f.object("Lib", 0, 0);
        let func = f.function(class, "Make");
        f.property(func, "Geometry", "StructProperty", 8, 12);
        f.property(func, "After", "FloatProperty", 20, 4);
        f.put::<i32>(func + UE427.struct_props_size, 24);
        let arr = f.object_array(&[class, func]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        let mut c = Call::new(&ue, UObjectPtr(class), "Make").unwrap();
        c.set("After", 2.5f32);
        let bytes: Vec<u8> = (1..=12).collect();
        c.set_bytes("Geometry", &bytes);
        assert_eq!(c.get_bytes("Geometry").as_deref(), Some(&bytes[..]));
        // the next parameter is untouched; a wrong length is refused
        assert_eq!(c.get::<f32>("After"), Some(2.5));
        c.set_bytes("Geometry", &[0; 16]);
        assert_eq!(c.get_bytes("Geometry").as_deref(), Some(&bytes[..]));
        assert_eq!(c.get_bytes("Missing"), None);
    }
}
