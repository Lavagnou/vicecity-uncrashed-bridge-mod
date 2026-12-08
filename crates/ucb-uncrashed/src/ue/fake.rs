// SPDX-License-Identifier: GPL-3.0-or-later
//! Fake Unreal memory for tests: an `FNamePool`, objects, classes and properties built by hand,
//! at the `UE427` offsets.

use super::layout::UE427 as L;

pub struct Fake {
    keep: Vec<Box<[u64]>>,
    pool: usize,
    block0: usize,
    cursor: usize,
}

impl Default for Fake {
    fn default() -> Self {
        Self::new()
    }
}

impl Fake {
    pub fn new() -> Self {
        let mut f = Fake {
            keep: Vec::new(),
            pool: 0,
            block0: 0,
            cursor: 0,
        };
        f.pool = f.alloc(0x10 + 8 * 4);
        f.block0 = f.alloc(0x4000);
        f.put::<usize>(f.pool + L.pool_blocks, f.block0);
        f.put::<u32>(f.pool + 8, 0); // CurrentBlock
        assert_eq!(f.name("None"), 0);
        f
    }

    /// Zeroed area of `size` bytes, 8-aligned, that lives as long as `self`.
    pub fn alloc(&mut self, size: usize) -> usize {
        let b = vec![0u64; size.div_ceil(8)].into_boxed_slice();
        let a = b.as_ptr() as usize;
        self.keep.push(b);
        a
    }

    pub fn put<T: Copy>(&self, addr: usize, v: T) {
        // SAFETY: addresses taken from `alloc`, within bounds by construction of the tests.
        unsafe { (addr as *mut T).write_unaligned(v) }
    }

    /// Adds a narrow entry to block 0; returns its comparison index.
    pub fn name(&mut self, s: &str) -> u32 {
        let at = self.block0 + self.cursor;
        self.put::<u16>(at, (s.len() as u16) << 6);
        for (i, b) in s.bytes().enumerate() {
            self.put::<u8>(at + 2 + i, b);
        }
        let idx = (self.cursor / 2) as u32;
        self.cursor += (2 + s.len()).next_multiple_of(2);
        idx
    }

    pub fn pool(&self) -> usize {
        self.pool
    }

    /// A 0x60-byte object named `name`, of class `class`, with outer `outer`.
    pub fn object(&mut self, name: &str, class: usize, outer: usize) -> usize {
        let o = self.alloc(0x60);
        let n = self.name(name);
        self.put::<u32>(o + L.obj_name, n);
        self.put::<usize>(o + L.obj_class, class);
        self.put::<usize>(o + L.obj_outer, outer);
        o
    }

    /// A property `name` of type `kind` at `offset`, at the head of `owner`'s properties.
    pub fn property(
        &mut self,
        owner: usize,
        name: &str,
        kind: &str,
        offset: u32,
        size: u32,
    ) -> usize {
        let fclass = self.alloc(0x10);
        let k = self.name(kind);
        self.put::<u32>(fclass, k);
        let f = self.alloc(0x50);
        let n = self.name(name);
        self.put::<usize>(f + L.ffield_class, fclass);
        self.put::<u32>(f + L.ffield_name, n);
        self.put::<u32>(f + L.prop_offset, offset);
        self.put::<u32>(f + L.prop_element_size, size);
        // SAFETY: read within an area from `alloc`.
        let head = unsafe { ((owner + L.struct_child_props) as *const usize).read() };
        self.put::<usize>(f + L.ffield_next, head);
        self.put::<usize>(owner + L.struct_child_props, f);
        f
    }

    /// A function `name` at the head of `owner`'s children.
    pub fn function(&mut self, owner: usize, name: &str) -> usize {
        let fun = self.object(name, 0, owner);
        // SAFETY: read within an area from `alloc`.
        let head = unsafe { ((owner + L.struct_children) as *const usize).read() };
        self.put::<usize>(fun + L.field_next, head);
        self.put::<usize>(owner + L.struct_children, fun);
        fun
    }

    /// A single-chunk `FUObjectArray` containing `objects`.
    pub fn object_array(&mut self, objects: &[usize]) -> usize {
        let arr = self.alloc(0x40);
        let chunk = self.alloc(L.item_size * objects.len().max(1));
        let chunks = self.alloc(8);
        for (i, &o) in objects.iter().enumerate() {
            self.put::<usize>(chunk + i * L.item_size, o);
            self.put::<i32>(o + L.obj_index, i as i32);
        }
        self.put::<usize>(chunks, chunk);
        self.put::<usize>(arr + L.objarray_objects, chunks);
        self.put::<i32>(arr + L.objarray_num, objects.len() as i32);
        arr
    }
}
