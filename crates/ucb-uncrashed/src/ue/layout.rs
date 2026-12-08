// SPDX-License-Identifier: GPL-3.0-or-later
//! UE 4.27 offsets and addresses specific to an Uncrashed build (`docs/re-notes.md` § 1).

/// UE 4.27 structure offsets (verified in memory on build 26145167).
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub obj_index: usize,
    pub obj_class: usize,
    pub obj_name: usize,
    pub obj_outer: usize,
    pub field_next: usize,
    pub struct_super: usize,
    pub struct_children: usize,
    pub struct_child_props: usize,
    pub struct_props_size: usize,
    pub ffield_class: usize,
    pub ffield_next: usize,
    pub ffield_name: usize,
    pub prop_element_size: usize,
    pub prop_offset: usize,
    pub pool_current_block: usize,
    pub pool_blocks: usize,
    pub objarray_objects: usize,
    pub objarray_num: usize,
    pub item_size: usize,
    /// `FUObjectItem::Flags` (internal flags: pending destruction, unreachable).
    pub item_flags: usize,
    pub chunk: usize,
    pub vt_process_event: usize,
    pub vt_engine_tick: usize,
}

pub const UE427: Layout = Layout {
    obj_index: 0x0C,
    obj_class: 0x10,
    obj_name: 0x18,
    obj_outer: 0x20,
    field_next: 0x28,
    struct_super: 0x40,
    struct_children: 0x48,
    struct_child_props: 0x50,
    struct_props_size: 0x58,
    ffield_class: 0x08,
    ffield_next: 0x20,
    ffield_name: 0x28,
    prop_element_size: 0x3C,
    prop_offset: 0x4C,
    pool_current_block: 0x08,
    pool_blocks: 0x10,
    objarray_objects: 0x10,
    objarray_num: 0x24,
    item_size: 24,
    item_flags: 8,
    chunk: 65536,
    vt_process_event: 68,
    vt_engine_tick: 86,
};

/// What identifies an Uncrashed build and its addresses (RVAs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Build {
    pub timestamp: u32,
    pub image_size: u32,
    pub rva_objects: usize,
    pub rva_pool: usize,
    pub rva_gengine: usize,
    pub rva_unfocused_volume: usize,
    pub rva_unfocused_volume_init: usize,
}

/// Steam build 26145167 (exe of 2026-10-22).
pub const BUILD_26145167: Build = Build {
    timestamp: 0x6ADA_400D,
    image_size: 0x54D_B000,
    rva_objects: 0x4E7_5E40,
    rva_pool: 0x4E3_9700,
    rva_gengine: 0x4FB_9AB8,
    rva_unfocused_volume: 0x4DE_6F18,
    rva_unfocused_volume_init: 0x4DE_6F6C,
};

/// The builds known to the bridge.
pub const KNOWN_BUILDS: &[Build] = &[BUILD_26145167];
