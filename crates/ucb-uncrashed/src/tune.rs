// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional tuning of the bridge, read once from `ucb-tune.txt` next to the bridge DLL
//! (`key = value` lines, `#` starts a comment). A missing file or key changes nothing.
//!
//! - `arm = hold`: Uncrashed's Arm button is held for as long as the mod flies a drone that is
//!   ready, whatever the player's arm control says (see `drone::set_raw_axes`).

use std::sync::OnceLock;

/// What `ucb-tune.txt` asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tune {
    pub arm_hold: bool,
}

/// The tuning a file's text asks for; lines it does not understand are left out.
#[must_use]
pub fn parse(text: &str) -> Tune {
    let mut t = Tune::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("arm") {
            t.arm_hold = value.trim().eq_ignore_ascii_case("hold");
        }
    }
    t
}

static TUNE: OnceLock<Tune> = OnceLock::new();

/// The tuning of this run (the file is read at the first call).
#[must_use]
pub fn get() -> Tune {
    *TUNE.get_or_init(|| {
        crate::boot::dll_path()
            .and_then(|dll| std::fs::read_to_string(dll.with_file_name("ucb-tune.txt")).ok())
            .map(|text| parse(&text))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tuning_file_is_read_line_by_line() {
        assert!(parse("# test\nArm = Hold  # always armed\n").arm_hold);
        assert_eq!(parse(""), Tune::default());
        assert_eq!(parse("arm = switch\nx"), Tune::default());
        assert!(!parse("# arm = hold").arm_hold);
    }
}
