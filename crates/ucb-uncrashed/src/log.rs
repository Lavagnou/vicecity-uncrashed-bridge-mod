// SPDX-License-Identifier: GPL-3.0-or-later
//! Bridge log: `ucb-uncrashed-<date>-<time>.log` next to the DLL.

use std::io::Write;
use std::sync::Mutex;

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn open(path: &std::path::Path) {
    if let Ok(f) = std::fs::File::create(path)
        && let Ok(mut g) = FILE.lock()
    {
        *g = Some(f);
    }
}

pub fn write(args: std::fmt::Arguments<'_>) {
    let Ok(mut g) = FILE.lock() else { return };
    if let Some(f) = g.as_mut() {
        let _ = writeln!(f, "[{:>10}] {args}", crate::now_ms());
        let _ = f.flush();
    }
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::log::write(format_args!($($t)*)) };
}
