// SPDX-License-Identifier: GPL-3.0-or-later
//! The developer's tools inside Uncrashed, built only with the `dev-probes` feature
//! (`tools\install.ps1 -Dev`): the reflection explorer and its probes (`ucb-explore.txt` next
//! to the bridge) and the lens measurement (`ucb-lens-test.txt`), see `docs/dev-probes.md`.
//!
//! Without the feature, [`DevTools`] is an empty type whose calls do nothing: the released
//! bridge holds none of them.

use crate::ue::{UObjectPtr, Ue};

/// Are the tools built in? (Spares the released bridge what only they need.)
pub const BUILT: bool = cfg!(feature = "dev-probes");

#[cfg(feature = "dev-probes")]
pub use with_tools::DevTools;
#[cfg(not(feature = "dev-probes"))]
pub use without_tools::DevTools;

#[cfg(feature = "dev-probes")]
mod with_tools {
    use super::{UObjectPtr, Ue};

    /// The tools of this session, each inert without its trigger file.
    pub struct DevTools {
        explore: crate::explore::Explorer,
        lens_test: crate::lens_test::LensTest,
        #[cfg(windows)]
        signal_test: crate::signal_test::SignalTest,
        range_probe: crate::range_probe::RangeProbe,
    }

    impl Default for DevTools {
        fn default() -> DevTools {
            DevTools::new()
        }
    }

    impl DevTools {
        /// Looks for the trigger files next to the bridge.
        #[must_use]
        pub fn new() -> DevTools {
            DevTools {
                explore: crate::explore::Explorer::from_trigger_file(),
                lens_test: crate::lens_test::LensTest::from_trigger_file(),
                #[cfg(windows)]
                signal_test: crate::signal_test::SignalTest::from_trigger_file(),
                range_probe: crate::range_probe::RangeProbe::from_trigger_file(),
            }
        }

        /// One game tick; `pawn` is the drone's when flying, `steady` when Uncrashed is not paused. A message for the shared header
        /// (the lens measurement's phase), if any.
        pub fn tick(
            &mut self,
            ue: &Ue,
            now_ms: u64,
            world: Option<UObjectPtr>,
            pawn: Option<UObjectPtr>,
            steady: bool,
        ) -> Option<String> {
            self.explore.tick(ue, now_ms, pawn.is_some());
            self.explore.collisions_tick(ue, now_ms, world, pawn);
            #[cfg(windows)]
            self.signal_test.tick(ue, now_ms, pawn, steady);
            self.range_probe.tick(ue, now_ms, pawn, steady);
            self.lens_test.tick(ue, now_ms, pawn)
        }
    }
}

#[cfg(not(feature = "dev-probes"))]
mod without_tools {
    use super::{UObjectPtr, Ue};

    /// No tools in this build.
    pub struct DevTools;

    impl Default for DevTools {
        fn default() -> DevTools {
            DevTools::new()
        }
    }

    impl DevTools {
        /// Nothing to look for (built without `dev-probes`).
        #[must_use]
        pub fn new() -> DevTools {
            DevTools
        }

        /// Nothing (built without `dev-probes`).
        #[inline]
        pub fn tick(
            &mut self,
            _: &Ue,
            _: u64,
            _: Option<UObjectPtr>,
            _: Option<UObjectPtr>,
            _: bool,
        ) -> Option<String> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    /// The released bridge carries no tool state at all.
    #[cfg(not(feature = "dev-probes"))]
    #[test]
    fn released_build_holds_no_tool() {
        assert_eq!(std::mem::size_of::<super::DevTools>(), 0);
    }
}
