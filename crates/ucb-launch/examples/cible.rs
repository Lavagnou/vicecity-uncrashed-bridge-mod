// SPDX-License-Identifier: GPL-3.0-or-later
//! Target process for the injection tests: waits 10 s, then exits.
fn main() {
    std::thread::sleep(std::time::Duration::from_secs(10));
}
