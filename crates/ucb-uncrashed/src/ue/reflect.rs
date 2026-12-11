// SPDX-License-Identifier: GPL-3.0-or-later
//! Unreal objects, classes, functions and properties, found by name.

use super::layout::{Build, Layout, UE427};
use super::{mem, names};
use std::cell::RefCell;
use std::collections::HashMap;

/// Address of a `UObject` (or a `UClass`, `UFunction`…) in Uncrashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UObjectPtr(pub usize);

impl UObjectPtr {
    pub fn is_null(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum UeError {
    /// The loaded exe is not a build known to the bridge.
    UnknownBuild { timestamp: u32, image_size: u32 },
    /// A consistency check failed.
    Validation(&'static str),
}

impl std::fmt::Display for UeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UeError::UnknownBuild {
                timestamp,
                image_size,
            } => {
                write!(
                    f,
                    "unknown Uncrashed version (exe {timestamp:#x}, image {image_size:#x})"
                )
            }
            UeError::Validation(what) => write!(f, "reflection check failed: {what}"),
        }
    }
}

/// `EInternalObjectFlags::PendingKill` (UE 4.27).
pub const PENDING_KILL: i32 = 1 << 29;
/// `EInternalObjectFlags::Unreachable` (UE 4.27).
pub const UNREACHABLE: i32 = 1 << 28;

pub struct Ue {
    base: usize,
    pool: usize,
    objects: usize,
    l: Layout,
    build: Build,
    cache: RefCell<HashMap<String, Option<UObjectPtr>>>,
    classes: RefCell<ClassIndex>,
    /// Functions and properties found: (owner, 'f'|'p', name) → address.
    members: RefCell<HashMap<(usize, char, String), usize>>,
}

struct ClassIndex {
    map: HashMap<String, UObjectPtr>,
    /// Object count when built (`usize::MAX`: never built).
    indexed_at: usize,
}

impl Ue {
    pub fn from_parts(
        base: usize,
        pool: usize,
        objects: usize,
        layout: Layout,
        build: Build,
    ) -> Ue {
        Ue {
            base,
            pool,
            objects,
            l: layout,
            build,
            cache: RefCell::new(HashMap::new()),
            members: RefCell::new(HashMap::new()),
            classes: RefCell::new(ClassIndex {
                map: HashMap::new(),
                indexed_at: usize::MAX,
            }),
        }
    }

    /// Recognizes the exe loaded at `base` among `builds`, then checks the reflection.
    ///
    /// # Safety
    /// `base` is the address of a loaded PE image (reads are checked anyway).
    pub unsafe fn locate(base: usize, builds: &[Build]) -> Result<Ue, UeError> {
        // SAFETY: caller's contract.
        let ue = unsafe { Ue::identify(base, builds) }?;
        ue.validate()?;
        Ok(ue)
    }

    /// Recognizes the exe loaded at `base` among `builds` from its PE header, without reading
    /// anything from the engine (which may not exist yet).
    ///
    /// # Safety
    /// `base` is the address of a loaded PE image (reads are checked anyway).
    pub unsafe fn identify(base: usize, builds: &[Build]) -> Result<Ue, UeError> {
        let bad = || UeError::Validation("PE header unreadable");
        let nt = base + mem::read::<u32>(base + 0x3C).ok_or_else(bad)? as usize;
        let timestamp = mem::read::<u32>(nt + 8).ok_or_else(bad)?;
        let image_size = mem::read::<u32>(nt + 0x50).ok_or_else(bad)?;
        let build = *builds
            .iter()
            .find(|b| b.timestamp == timestamp && b.image_size == image_size)
            .ok_or(UeError::UnknownBuild {
                timestamp,
                image_size,
            })?;
        Ok(Ue::from_parts(
            base,
            base + build.rva_pool,
            base + build.rva_objects,
            UE427,
            build,
        ))
    }

    /// Checks that the reflection is readable: `None` at index 0 of the name pool, plausible object
    /// count. Fails as long as the engine is not built.
    pub fn validate(&self) -> Result<(), UeError> {
        // SAFETY: pool address taken from a recognized build; reads are checked.
        if unsafe { names::resolve(self.pool as *const u8, 0) }.as_deref() != Some("None") {
            return Err(UeError::Validation("FNamePool: index 0 is not \"None\""));
        }
        if !(1..=2_000_000).contains(&self.object_count()) {
            return Err(UeError::Validation(
                "GUObjectArray: implausible object count",
            ));
        }
        Ok(())
    }

    pub fn base(&self) -> usize {
        self.base
    }

    pub fn build(&self) -> &Build {
        &self.build
    }

    pub fn layout(&self) -> &Layout {
        &self.l
    }

    /// The engine object (`GEngine`), if it already exists.
    pub fn gengine(&self) -> Option<UObjectPtr> {
        mem::ptr(self.base + self.build.rva_gengine).map(UObjectPtr)
    }

    pub fn object_count(&self) -> usize {
        mem::read::<i32>(self.objects + self.l.objarray_num).map_or(0, |n| n.max(0) as usize)
    }

    /// Is `o` still a live Unreal object? Its slot in the object array (at the index it carries)
    /// must point to it, with no destruction flag. A destroyed then collected object often keeps
    /// its class in memory: only this check rules it out before any call.
    pub fn is_live(&self, o: UObjectPtr) -> bool {
        let Some(index) = mem::read::<i32>(o.0 + self.l.obj_index) else {
            return false;
        };
        if o.0 == 0 || index < 0 || index as usize >= self.object_count() {
            return false;
        }
        let i = index as usize;
        let Some(chunk) = mem::ptr(self.objects + self.l.objarray_objects)
            .and_then(|chunks| mem::ptr(chunks + 8 * (i / self.l.chunk)))
        else {
            return false;
        };
        let item = chunk + self.l.item_size * (i % self.l.chunk);
        mem::read::<usize>(item) == Some(o.0)
            && mem::read::<i32>(item + self.l.item_flags)
                .is_some_and(|f| f & (PENDING_KILL | UNREACHABLE) == 0)
    }

    /// All live objects.
    pub fn objects(&self) -> impl Iterator<Item = UObjectPtr> + '_ {
        let chunks = mem::ptr(self.objects + self.l.objarray_objects);
        (0..self.object_count()).filter_map(move |i| {
            let chunk = mem::ptr(chunks? + 8 * (i / self.l.chunk))?;
            mem::ptr(chunk + self.l.item_size * (i % self.l.chunk)).map(UObjectPtr)
        })
    }

    fn name_entry(&self, at: usize) -> Option<String> {
        let index = mem::read::<u32>(at)?;
        // SAFETY: pool checked by `locate` (or fake in tests); reads are checked.
        unsafe { names::resolve(self.pool as *const u8, index) }
    }

    /// The `FName` stored at `addr`, without its number.
    pub fn fname_at(&self, addr: usize) -> Option<String> {
        self.name_entry(addr)
    }

    /// Short name (`Actor_12`, `BetaflightComponent`…).
    pub fn name_of(&self, o: UObjectPtr) -> Option<String> {
        let base = self.name_entry(o.0 + self.l.obj_name)?;
        let number = mem::read::<u32>(o.0 + self.l.obj_name + 4)?;
        Some(if number > 0 {
            format!("{base}_{}", number - 1)
        } else {
            base
        })
    }

    pub fn class_of(&self, o: UObjectPtr) -> Option<UObjectPtr> {
        mem::ptr(o.0 + self.l.obj_class).map(UObjectPtr)
    }

    pub fn outer_of(&self, o: UObjectPtr) -> Option<UObjectPtr> {
        mem::ptr(o.0 + self.l.obj_outer).map(UObjectPtr)
    }

    pub fn super_of(&self, class: UObjectPtr) -> Option<UObjectPtr> {
        mem::ptr(class.0 + self.l.struct_super).map(UObjectPtr)
    }

    /// Unreal path: `/Script/Package.Object`, `/Game/Level.Level:PersistentLevel.Actor`.
    pub fn path_name(&self, o: UObjectPtr) -> String {
        let mut chain = vec![o];
        let mut cur = o;
        while let Some(outer) = self.outer_of(cur) {
            if chain.len() > 64 {
                break;
            }
            chain.push(outer);
            cur = outer;
        }
        chain.reverse();
        let mut out = String::new();
        for (i, &obj) in chain.iter().enumerate() {
            if i > 0 {
                // only chain[0] is a package; ":" when the outer is not a package but its own outer
                // is (subobject: `Level.Level:PersistentLevel`)
                out.push(if i == 2 { ':' } else { '.' });
            }
            out.push_str(&self.name_of(obj).unwrap_or_else(|| "?".into()));
        }
        out
    }

    /// `Class /Path.Object`, as Unreal writes it.
    pub fn full_name(&self, o: UObjectPtr) -> String {
        let class = self
            .class_of(o)
            .and_then(|c| self.name_of(c))
            .unwrap_or_else(|| "?".into());
        format!("{class} {}", self.path_name(o))
    }

    pub fn is_a(&self, o: UObjectPtr, class: UObjectPtr) -> bool {
        let mut c = self.class_of(o);
        let mut depth = 0;
        while let Some(k) = c {
            if k == class {
                return true;
            }
            depth += 1;
            if depth > 64 {
                return false;
            }
            c = self.super_of(k);
        }
        false
    }

    fn cached(&self, key: String, find: impl FnOnce() -> Option<UObjectPtr>) -> Option<UObjectPtr> {
        if let Some(&hit) = self.cache.borrow().get(&key) {
            return hit;
        }
        let found = find();
        if found.is_some() {
            self.cache.borrow_mut().insert(key, found);
        }
        found
    }

    /// The class with short name `short` (native or Blueprint class). All classes are indexed in
    /// one pass; the index is rebuilt if a class is missing and the object count has changed
    /// (Blueprint classes loaded later).
    pub fn find_class(&self, short: &str) -> Option<UObjectPtr> {
        if let Some(&c) = self.classes.borrow().map.get(short) {
            return Some(c);
        }
        let count = self.object_count();
        if self.classes.borrow().indexed_at == count {
            return None;
        }
        let mut map = HashMap::new();
        let mut metas: HashMap<UObjectPtr, bool> = HashMap::new();
        for o in self.objects() {
            let Some(class) = self.class_of(o) else {
                continue;
            };
            let is_class = *metas
                .entry(class)
                .or_insert_with(|| self.name_of(class).is_some_and(|n| n.ends_with("Class")));
            if is_class && let Some(n) = self.name_of(o) {
                map.entry(n).or_insert(o);
            }
        }
        let found = map.get(short).copied();
        *self.classes.borrow_mut() = ClassIndex {
            map,
            indexed_at: count,
        };
        found
    }

    /// The object at path `path` (`/Script/Engine.Default__GameplayStatics`…).
    pub fn find_path(&self, path: &str) -> Option<UObjectPtr> {
        let short = path.rsplit(['.', ':']).next()?.to_owned();
        self.cached(format!("path:{path}"), || {
            self.objects().find(|&o| {
                self.name_of(o).as_deref() == Some(short.as_str()) && self.path_name(o) == path
            })
        })
    }

    /// First live object of `class` (or of a subclass), excluding default objects. No cache:
    /// actors change from one level to the next.
    pub fn first_of(&self, class: UObjectPtr) -> Option<UObjectPtr> {
        self.objects().find(|&o| {
            self.is_a(o, class) && !self.name_of(o).is_some_and(|n| n.starts_with("Default__"))
        })
    }

    /// All live objects of `class`, excluding default objects.
    pub fn all_of(&self, class: UObjectPtr) -> Vec<UObjectPtr> {
        self.objects()
            .filter(|&o| {
                self.is_a(o, class)
                    && !self.name_of(o).is_some_and(|n| n.starts_with("Default__"))
                    && self.is_live(o)
            })
            .collect()
    }

    /// Function `name` of `class` or of a parent class.
    pub fn find_function(&self, class: UObjectPtr, name: &str) -> Option<UObjectPtr> {
        self.member(class, 'f', name, || {
            self.find_function_uncached(class, name).map(|f| f.0)
        })
        .map(UObjectPtr)
    }

    /// Cached lookup (classes do not change as long as the process lives).
    fn member(
        &self,
        owner: UObjectPtr,
        kind: char,
        name: &str,
        find: impl FnOnce() -> Option<usize>,
    ) -> Option<usize> {
        let key = (owner.0, kind, name.to_owned());
        if let Some(&hit) = self.members.borrow().get(&key) {
            return Some(hit);
        }
        let found = find()?;
        self.members.borrow_mut().insert(key, found);
        Some(found)
    }

    fn find_function_uncached(&self, class: UObjectPtr, name: &str) -> Option<UObjectPtr> {
        let mut c = Some(class);
        while let Some(k) = c {
            let mut child = mem::ptr(k.0 + self.l.struct_children);
            let mut n = 0;
            while let Some(f) = child {
                if self
                    .name_of(UObjectPtr(f))
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
                {
                    return Some(UObjectPtr(f));
                }
                n += 1;
                if n > 4096 {
                    break;
                }
                child = mem::ptr(f + self.l.field_next);
            }
            c = self.super_of(k);
        }
        None
    }

    /// Names of the functions and properties `owner` declares itself (diagnostics).
    pub fn member_names(&self, owner: UObjectPtr) -> (Vec<String>, Vec<String>) {
        let mut functions = Vec::new();
        let mut child = mem::ptr(owner.0 + self.l.struct_children);
        while let Some(f) = child.filter(|_| functions.len() < 256) {
            functions.extend(self.name_of(UObjectPtr(f)));
            child = mem::ptr(f + self.l.field_next);
        }
        let mut properties = Vec::new();
        let mut field = mem::ptr(owner.0 + self.l.struct_child_props);
        while let Some(f) = field.filter(|_| properties.len() < 256) {
            properties.extend(self.name_entry(f + self.l.ffield_name));
            field = mem::ptr(f + self.l.ffield_next);
        }
        (functions, properties)
    }

    /// Offset of property `name` of `owner` (class, struct or function), parents included.
    pub fn property_offset(&self, owner: UObjectPtr, name: &str) -> Option<usize> {
        self.property(owner, name)
            .and_then(|f| mem::read::<u32>(f + self.l.prop_offset))
            .map(|o| o as usize)
    }

    /// Size in bytes of property `name` of `owner` (one element), parents included.
    pub fn property_size(&self, owner: UObjectPtr, name: &str) -> Option<usize> {
        self.property(owner, name)
            .and_then(|f| mem::read::<u32>(f + self.l.prop_element_size))
            .map(|s| s as usize)
    }

    /// Address of `FProperty` `name` of `owner`, parents included.
    pub fn property(&self, owner: UObjectPtr, name: &str) -> Option<usize> {
        self.member(owner, 'p', name, || self.property_uncached(owner, name))
    }

    fn property_uncached(&self, owner: UObjectPtr, name: &str) -> Option<usize> {
        let mut c = Some(owner);
        while let Some(k) = c {
            let mut field = mem::ptr(k.0 + self.l.struct_child_props);
            let mut n = 0;
            while let Some(f) = field {
                // FNames compare without case, as in Unreal
                if self
                    .name_entry(f + self.l.ffield_name)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
                {
                    return Some(f);
                }
                n += 1;
                if n > 4096 {
                    break;
                }
                field = mem::ptr(f + self.l.ffield_next);
            }
            c = self.super_of(k);
        }
        None
    }

    /// Size of a function's parameters (`PropertiesSize`).
    pub fn params_size(&self, func: UObjectPtr) -> Option<usize> {
        mem::read::<i32>(func.0 + self.l.struct_props_size).map(|s| s.max(0) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ue::fake::Fake;
    use crate::ue::layout::{BUILD_26145167, UE427};

    struct TestWorld {
        f: Fake,
        ue: Ue,
        class_a: usize,
        class_b: usize,
        drone: usize,
    }

    fn test_world() -> TestWorld {
        let mut f = Fake::new();
        let meta = f.object("Class", 0, 0);
        let package = f.object("/Script/Uncrashed", 0, 0);
        let class_b = f.object("DronePawn", meta, package);
        let class_a = f.object("BetaflightDronePawn", meta, package);
        f.put::<usize>(class_a + UE427.struct_super, class_b);
        f.property(class_b, "Speed", "FloatProperty", 0x10, 4);
        f.property(class_a, "Mass", "FloatProperty", 0x2A0, 4);
        f.function(class_b, "SafeTeleport");
        let level = f.object("PersistentLevel", 0, 0);
        let drone = f.object("BP_FPVDrone_Pawn_C_1", class_a, level);
        let cdo = f.object("Default__BetaflightDronePawn", class_a, package);
        let arr = f.object_array(&[meta, package, class_b, class_a, level, cdo, drone]);
        let ue = Ue::from_parts(0, f.pool(), arr, UE427, BUILD_26145167);
        TestWorld {
            f,
            ue,
            class_a,
            class_b,
            drone,
        }
    }

    #[test]
    fn live_object_or_not() {
        let mut m = test_world();
        let drone = UObjectPtr(m.drone);
        assert!(m.ue.is_live(drone));
        let chunks = mem::ptr(m.ue.objects + UE427.objarray_objects).unwrap();
        let item = mem::ptr(chunks).unwrap() + UE427.item_size * 6;
        // flagged for destruction, then unreachable (garbage collector)
        m.f.put::<i32>(item + UE427.item_flags, PENDING_KILL);
        assert!(!m.ue.is_live(drone));
        m.f.put::<i32>(item + UE427.item_flags, UNREACHABLE);
        assert!(!m.ue.is_live(drone));
        m.f.put::<i32>(item + UE427.item_flags, 0);
        assert!(m.ue.is_live(drone));
        // slot reused by another object: the old pointer is dead
        let other = m.f.object("Other", m.class_a, 0);
        m.f.put::<usize>(item, other);
        assert!(!m.ue.is_live(drone));
        // never registered, index outside the array, null
        let unknown = UObjectPtr(m.f.object("Unknown", m.class_a, 0));
        assert!(!m.ue.is_live(unknown));
        m.f.put::<i32>(unknown.0 + UE427.obj_index, 1_000_000);
        assert!(!m.ue.is_live(unknown));
        assert!(!m.ue.is_live(UObjectPtr(0)));
    }

    #[test]
    fn inherited_property() {
        let m = test_world();
        assert_eq!(
            m.ue.property_offset(UObjectPtr(m.class_a), "Speed"),
            Some(0x10)
        );
        assert_eq!(
            m.ue.property_offset(UObjectPtr(m.class_a), "Mass"),
            Some(0x2A0)
        );
        // FNames ignore case: one spelling is stored for all ("Filename" for "FileName")
        assert_eq!(
            m.ue.property_offset(UObjectPtr(m.class_a), "mASS"),
            Some(0x2A0)
        );
        assert_eq!(m.ue.property_offset(UObjectPtr(m.class_a), "Missing"), None);
        assert_eq!(m.ue.property_offset(UObjectPtr(m.class_b), "Mass"), None);
    }

    #[test]
    fn inherited_function() {
        let m = test_world();
        assert!(
            m.ue.find_function(UObjectPtr(m.class_a), "SafeTeleport")
                .is_some()
        );
        assert!(
            m.ue.find_function(UObjectPtr(m.class_a), "Teleport")
                .is_none()
        );
    }

    #[test]
    fn classes_and_objects_found() {
        let m = test_world();
        assert_eq!(
            m.ue.find_class("BetaflightDronePawn"),
            Some(UObjectPtr(m.class_a))
        );
        assert_eq!(
            m.ue.find_class("PersistentLevel"),
            None,
            "an object that is not a class"
        );
        assert_eq!(
            m.ue.full_name(UObjectPtr(m.class_a)),
            "Class /Script/Uncrashed.BetaflightDronePawn"
        );
        // the first object of the class (or of a subclass), without the default object
        assert_eq!(
            m.ue.first_of(UObjectPtr(m.class_b)),
            Some(UObjectPtr(m.drone))
        );
        assert!(m.ue.is_a(UObjectPtr(m.drone), UObjectPtr(m.class_b)));
        assert_eq!(
            m.ue.find_path("/Script/Uncrashed.DronePawn"),
            Some(UObjectPtr(m.class_b))
        );
        assert_eq!(
            m.ue.path_name(UObjectPtr(m.drone)),
            "PersistentLevel.BP_FPVDrone_Pawn_C_1",
            "object whose outer is a package: separator \".\""
        );
        let _ = &m.f;
    }

    #[test]
    fn unknown_build_rejected() {
        let mut f = Fake::new();
        let image = f.alloc(0x400);
        f.put::<u32>(image + 0x3C, 0x100); // e_lfanew
        f.put::<u32>(image + 0x100 + 8, 0x1234); // TimeDateStamp
        f.put::<u32>(image + 0x100 + 0x50, 0x54DB000); // SizeOfImage
        // SAFETY: readable fake header.
        let r = unsafe { Ue::locate(image, &[BUILD_26145167]) };
        assert!(matches!(
            r,
            Err(UeError::UnknownBuild {
                timestamp: 0x1234,
                image_size: 0x54DB000
            })
        ));
    }

    #[test]
    fn known_build_identified_before_the_engine() {
        // exe recognized, but engine not built yet (pool and objects unreadable): identified
        // right away, validated only later
        let mut f = Fake::new();
        let image = f.alloc(0x400);
        f.put::<u32>(image + 0x3C, 0x100);
        f.put::<u32>(image + 0x100 + 8, BUILD_26145167.timestamp);
        f.put::<u32>(image + 0x100 + 0x50, BUILD_26145167.image_size);
        // SAFETY: readable fake header; the rest is read with checked reads.
        let ue = unsafe { Ue::identify(image, &[BUILD_26145167]) }.unwrap();
        assert_eq!(ue.build(), &BUILD_26145167);
        assert!(matches!(ue.validate(), Err(UeError::Validation(_))));
    }
}
