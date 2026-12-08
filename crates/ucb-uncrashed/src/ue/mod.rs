// SPDX-License-Identifier: GPL-3.0-or-later
//! Unreal Engine 4.27 reflection inside the Uncrashed process (offsets and RVAs:
//! `docs/re-notes.md` § 1). Every read goes through [`mem::read`]: Uncrashed never crashes on a
//! bad pointer.

pub mod call;
#[cfg(test)]
pub mod fake;
pub mod layout;
pub mod mem;
pub mod names;
pub mod reflect;

pub use reflect::{UObjectPtr, Ue, UeError};
