// SPDX-License-Identifier: GPL-3.0-or-later
//! Mod log: `<launcher>\logs\ucb-gta6-<YYYYMMDD-HHMMSS>.log`, next to the
//! launcher's logs (Darner or larp, see [`crate::runner`]).

use std::fs::File;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::NaiveDateTime;

/// Log file name for a session started at `at` (local time).
pub fn file_name(at: NaiveDateTime) -> String {
    at.format("ucb-gta6-%Y%m%d-%H%M%S.log").to_string()
}

/// Opens this session's log and points `tracing` at it. Returns its path,
/// or `None` if it could not be created (the mod then runs without a log).
/// Once per process.
pub fn init() -> Option<PathBuf> {
    let dir = crate::runner::logs_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(file_name(chrono::Local::now().naive_local()));
    let file = File::create(&path).ok()?;
    tracing_subscriber::fmt()
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .with_thread_ids(true)
        .try_init()
        .ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn file_name_format() {
        let at = NaiveDate::from_ymd_opt(2026, 12, 5)
            .unwrap()
            .and_hms_opt(14, 3, 9)
            .unwrap();
        assert_eq!(file_name(at), "ucb-gta6-20261205-140309.log");
    }
}
