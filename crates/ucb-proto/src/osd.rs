// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's OSD as the player set it up (layout, style, live values), read by the bridge from
//! the live widgets and drawn again by the client: positions are fractions of Uncrashed's
//! viewport, sizes fractions of its height, colours linear as Unreal keeps them.

use crate::presets::{fixed, text};

/// At most this many items (texts and drawn gauges) per frame.
pub const MAX_OSD_ITEMS: usize = 64;
/// Room for an item's text, NUL included.
pub const OSD_TEXT_LEN: usize = 48;
/// At most this many font faces.
pub const MAX_OSD_FACES: usize = 8;
/// Room for a face's name, NUL included.
pub const OSD_FACE_LEN: usize = 48;

/// `flags`: the element blinks (Uncrashed's `Blink`, at the table's period).
pub const OSD_BLINK: u8 = 1;

/// What an item is. Gauges are drawn by the client from `values`, never with Uncrashed's
/// materials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OsdKind {
    Text = 1,
    /// `values[0]`: voltage per cell.
    Battery = 2,
    /// `values`: damage of each propeller, 0 to 1.
    PropsDamage = 3,
    /// `values[0..2]`: stick position, -1 to 1.
    Sticks = 4,
    /// `values[0..3]`: roll, pitch, largest pitch drawn.
    Horizon = 5,
    /// `values[0]`: heading in degrees.
    Compass = 6,
    /// `values[0]`: angle in degrees.
    Arrow = 7,
    /// `values[0]`: signal strength, 0 to 1.
    Signal = 8,
    /// `values`: input of each motor, 0 to 1.
    Motors = 9,
    Crosshair = 10,
    Home = 11,
    CamTilt = 12,
    Sidebars = 13,
    DownIcon = 14,
}

impl OsdKind {
    const ALL: [OsdKind; 14] = [
        OsdKind::Text,
        OsdKind::Battery,
        OsdKind::PropsDamage,
        OsdKind::Sticks,
        OsdKind::Horizon,
        OsdKind::Compass,
        OsdKind::Arrow,
        OsdKind::Signal,
        OsdKind::Motors,
        OsdKind::Crosshair,
        OsdKind::Home,
        OsdKind::CamTilt,
        OsdKind::Sidebars,
        OsdKind::DownIcon,
    ];
}

/// One text or gauge.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OsdItem {
    /// Left, top, right, bottom, in fractions of the viewport.
    pub rect: [f32; 4],
    /// Linear RGBA.
    pub color: [f32; 4],
    pub values: [f32; 4],
    /// Font size (pixels) in fractions of the viewport height.
    pub size: f32,
    /// Outline width (pixels) in fractions of the viewport height, 0 for none.
    pub outline: f32,
    pub kind: u8,
    /// Index in the table's faces.
    pub face: u8,
    /// 0 left, 1 centre, 2 right.
    pub justify: u8,
    pub flags: u8,
    text: [u8; OSD_TEXT_LEN],
}

impl OsdItem {
    #[must_use]
    pub fn new(kind: OsdKind, rect: [f32; 4]) -> OsdItem {
        OsdItem {
            rect,
            color: [1.0; 4],
            values: [0.0; 4],
            size: 0.0,
            outline: 0.0,
            kind: kind as u8,
            face: 0,
            justify: 0,
            flags: 0,
            text: [0; OSD_TEXT_LEN],
        }
    }

    #[must_use]
    pub fn kind(&self) -> Option<OsdKind> {
        OsdKind::ALL.into_iter().find(|k| *k as u8 == self.kind)
    }

    pub fn set_text(&mut self, s: &str) {
        self.text = fixed(s);
    }

    #[must_use]
    pub fn text(&self) -> String {
        text(&self.text)
    }
}

/// The whole OSD, as it sits in shared memory.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OsdTable {
    count: u32,
    face_count: u32,
    /// Blink period (Uncrashed's `BlinkPeriod`), in milliseconds.
    pub blink_ms: u32,
    /// Width / height of Uncrashed's viewport.
    pub aspect: f32,
    faces: [[u8; OSD_FACE_LEN]; MAX_OSD_FACES],
    items: [OsdItem; MAX_OSD_ITEMS],
}

impl Default for OsdTable {
    fn default() -> Self {
        OsdTable {
            count: 0,
            face_count: 0,
            blink_ms: 500,
            aspect: 16.0 / 9.0,
            faces: [[0; OSD_FACE_LEN]; MAX_OSD_FACES],
            items: [OsdItem::new(OsdKind::Text, [0.0; 4]); MAX_OSD_ITEMS],
        }
    }
}

impl OsdTable {
    /// False when the table is full.
    pub fn push(&mut self, item: OsdItem) -> bool {
        let n = self.count as usize;
        if n >= MAX_OSD_ITEMS {
            return false;
        }
        self.items[n] = item;
        self.count += 1;
        true
    }

    #[must_use]
    pub fn items(&self) -> &[OsdItem] {
        &self.items[..(self.count as usize).min(MAX_OSD_ITEMS)]
    }

    /// The index of a font face, listed on first use; `None` when the list is full or the name
    /// does not fit.
    pub fn face(&mut self, name: &str) -> Option<u8> {
        if name.len() >= OSD_FACE_LEN {
            return None;
        }
        let n = (self.face_count as usize).min(MAX_OSD_FACES);
        if let Some(i) = (0..n).find(|&i| text(&self.faces[i]) == name) {
            return Some(i as u8);
        }
        if n >= MAX_OSD_FACES {
            return None;
        }
        self.faces[n] = fixed(name);
        self.face_count += 1;
        Some(n as u8)
    }

    #[must_use]
    pub fn faces(&self) -> Vec<String> {
        (0..(self.face_count as usize).min(MAX_OSD_FACES))
            .map(|i| text(&self.faces[i]))
            .collect()
    }

    #[must_use]
    pub fn face_name(&self, i: u8) -> Option<String> {
        ((i as u32) < self.face_count.min(MAX_OSD_FACES as u32))
            .then(|| text(&self.faces[i as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_item(s: &str) -> OsdItem {
        let mut i = OsdItem::new(OsdKind::Text, [0.1, 0.2, 0.3, 0.4]);
        i.set_text(s);
        i
    }

    #[test]
    fn items_and_faces_round_trip() {
        let mut t = OsdTable::default();
        let regular = t.face("RobotoRegular").unwrap();
        let bold = t.face("RobotoBold").unwrap();
        assert_eq!((regular, bold), (0, 1));
        assert_eq!(t.face("RobotoRegular"), Some(0), "a face is listed once");
        let mut a = text_item("ACRO");
        a.face = bold;
        let mut b = OsdItem::new(OsdKind::Sticks, [0.2, 0.5, 0.4, 0.9]);
        b.values = [0.5, -1.0, 0.0, 0.0];
        assert!(t.push(a));
        assert!(t.push(b));
        let items = t.items();
        assert_eq!(items, [a, b]);
        assert_eq!(items[0].text(), "ACRO");
        assert_eq!(items[0].kind(), Some(OsdKind::Text));
        assert_eq!(items[1].kind(), Some(OsdKind::Sticks));
        assert_eq!(t.faces(), ["RobotoRegular", "RobotoBold"]);
        assert_eq!(t.face_name(1), Some("RobotoBold".to_string()));
        assert_eq!(t.face_name(5), None);
    }

    #[test]
    fn full_table_and_long_texts() {
        let mut t = OsdTable::default();
        for _ in 0..MAX_OSD_ITEMS {
            assert!(t.push(text_item("x")));
        }
        assert!(!t.push(text_item("one too many")));
        assert_eq!(t.items().len(), MAX_OSD_ITEMS);
        let long = text_item(&"é".repeat(OSD_TEXT_LEN));
        assert!(long.text().len() < OSD_TEXT_LEN);
        assert!(
            long.text().chars().all(|c| c == 'é'),
            "cut on a char boundary"
        );
        for n in 0..MAX_OSD_FACES {
            assert!(t.face(&format!("f{n}")).is_some());
        }
        assert_eq!(t.face("one more"), None);
        assert_eq!(
            t.face(&"x".repeat(OSD_FACE_LEN)),
            None,
            "a name that does not fit is not listed"
        );
    }

    #[test]
    fn unknown_kind_read_as_none() {
        let mut i = text_item("x");
        i.kind = 200;
        assert_eq!(i.kind(), None);
        assert_eq!(OsdTable::default().items(), []);
    }
}
