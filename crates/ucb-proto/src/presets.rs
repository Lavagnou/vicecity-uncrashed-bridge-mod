// SPDX-License-Identifier: GPL-3.0-or-later
//! Uncrashed's official drones (rows of `DT_DroneBuild_Presets`), published by the bridge.

/// At most this many presets (Uncrashed ships 7).
pub const MAX_PRESETS: usize = 16;
/// Room for a row name, NUL included.
pub const PRESET_ROW_LEN: usize = 32;
/// Room for a display name, NUL included.
pub const PRESET_NAME_LEN: usize = 64;

/// One official drone: its row name (what loads it) and its display name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub row: String,
    pub name: String,
}

/// The list as it sits in shared memory.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PresetTable {
    count: u32,
    rows: [[u8; PRESET_ROW_LEN]; MAX_PRESETS],
    names: [[u8; PRESET_NAME_LEN]; MAX_PRESETS],
}

impl Default for PresetTable {
    fn default() -> Self {
        PresetTable {
            count: 0,
            rows: [[0; PRESET_ROW_LEN]; MAX_PRESETS],
            names: [[0; PRESET_NAME_LEN]; MAX_PRESETS],
        }
    }
}

/// `s` NUL-terminated in `N` bytes, cut on a char boundary.
pub(crate) fn fixed<const N: usize>(s: &str) -> [u8; N] {
    let mut end = s.len().min(N - 1);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut b = [0; N];
    b[..end].copy_from_slice(&s.as_bytes()[..end]);
    b
}

pub(crate) fn text(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

impl PresetTable {
    /// Rows whose name does not fit are left out (they could not be loaded back).
    #[must_use]
    pub fn from_list(list: &[Preset]) -> PresetTable {
        let mut t = PresetTable::default();
        for p in list
            .iter()
            .filter(|p| p.row.len() < PRESET_ROW_LEN)
            .take(MAX_PRESETS)
        {
            let i = t.count as usize;
            t.rows[i] = fixed(&p.row);
            t.names[i] = fixed(&p.name);
            t.count += 1;
        }
        t
    }

    #[must_use]
    pub fn list(&self) -> Vec<Preset> {
        (0..(self.count as usize).min(MAX_PRESETS))
            .map(|i| Preset {
                row: text(&self.rows[i]),
                name: text(&self.names[i]),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(row: &str, name: &str) -> Preset {
        Preset {
            row: row.into(),
            name: name.into(),
        }
    }

    #[test]
    fn list_round_trip() {
        let list = vec![p("air65", "Air 65 II Champion"), p("5race", "5\" Race é")];
        assert_eq!(PresetTable::from_list(&list).list(), list);
        assert_eq!(PresetTable::default().list(), []);
    }

    #[test]
    fn oversized_entries() {
        let long_name = "é".repeat(PRESET_NAME_LEN);
        let list: Vec<Preset> = (0..MAX_PRESETS + 3)
            .map(|i| p(&format!("row{i}"), &long_name))
            .collect();
        let back = PresetTable::from_list(&list).list();
        assert_eq!(back.len(), MAX_PRESETS, "extra rows dropped");
        assert!(back[0].name.len() < PRESET_NAME_LEN, "name cut");
        assert!(
            back[0].name.chars().all(|c| c == 'é'),
            "cut on a char boundary"
        );
        // a row name that does not fit cannot be loaded back: left out
        let back =
            PresetTable::from_list(&[p(&"x".repeat(PRESET_ROW_LEN), "X"), p("KM", "K")]).list();
        assert_eq!(back, [p("KM", "K")]);
    }
}
