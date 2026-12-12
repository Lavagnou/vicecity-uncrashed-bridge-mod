// SPDX-License-Identifier: GPL-3.0-or-later
//! The developer's probes, built only with the `dev-probes` feature
//! (`tools\install.ps1 -Dev`): the collision probe, the streaming focus and character copies
//! search, the readers' trace and the settings diff, each enabled by the probe file
//! (`ucb-gta6-probe.txt` next to the mod) and its lines. They read the game to re-establish
//! addresses and structures after a game update (`docs/re-notes.md`).
//!
//! Without the feature, [`DevProbes`] is an empty type whose calls do nothing: the released
//! mod holds none of them.

use glam::DVec3;

/// The character on foot, for the probes.
#[derive(Clone, Copy, Debug)]
pub struct OnFoot {
    /// Their absolute position (centre).
    pub absolute: DVec3,
    pub cell: (i16, i16),
    /// The `CPed`.
    pub ped: usize,
}

/// One flight frame, for the probes.
#[derive(Clone, Copy, Debug)]
pub struct InFlight {
    /// The drone, absolute.
    pub drone: DVec3,
    /// Where the character is now, absolute.
    pub character: DVec3,
    /// Their takeoff place, absolute.
    pub home: DVec3,
    /// The `CPed`.
    pub ped: usize,
    /// The takeoff cell.
    pub cell: (i16, i16),
}

#[cfg(feature = "dev-probes")]
pub use with_probes::DevProbes;
#[cfg(not(feature = "dev-probes"))]
pub use without_probes::DevProbes;

#[cfg(feature = "dev-probes")]
mod with_probes {
    use super::{InFlight, OnFoot};
    use crate::game::{bounds_probe, focus_probe, read_trace, settings_diff};
    use crate::image::TitleImage;
    use glam::DVec3;
    use std::time::Instant;

    /// The probes of this session.
    #[derive(Default)]
    pub struct DevProbes {
        bounds: Option<bounds_probe::Probe>,
        bounds_checked: bool,
        focus: Option<focus_probe::FocusProbe>,
        focus_checked: bool,
        /// First seen on foot (the readers' trace waits for the character to settle).
        on_foot_since: Option<Instant>,
    }

    impl DevProbes {
        /// No probe started yet (each starts when first needed, if the probe file asks).
        #[must_use]
        pub fn new() -> DevProbes {
            DevProbes::default()
        }

        fn focus(&mut self, image: &TitleImage) -> Option<&mut focus_probe::FocusProbe> {
            if !self.focus_checked {
                self.focus_checked = true;
                self.focus = focus_probe::FocusProbe::start(image);
            }
            self.focus.as_mut()
        }

        /// Every frame on foot (game thread).
        pub fn on_foot(&mut self, image: &TitleImage, f: OnFoot) {
            let since = *self.on_foot_since.get_or_insert_with(Instant::now);
            let Some(probe) = self.focus(image) else {
                return;
            };
            probe.on_foot(focus_probe::Target {
                absolute: f.absolute,
                cell: f.cell,
                ped: f.ped,
            });
            if probe.settings_diff_wanted() {
                #[cfg(windows)]
                settings_diff::poll(image);
            }
            if probe.trace_wanted() {
                #[cfg(windows)]
                read_trace::poll(f.ped, since, image, &crate::game::bounds::SelfMemory);
            }
        }

        /// At takeoff (game thread).
        pub fn takeoff(&mut self, image: &TitleImage) {
            if !self.bounds_checked {
                self.bounds_checked = true;
                #[cfg(windows)]
                {
                    self.bounds = bounds_probe::Probe::start(image);
                }
            }
        }

        /// Each new drone state in flight: speed, simulation time, absolute position.
        pub fn drone_state(&mut self, vel: DVec3, sim_time_s: f64, at: DVec3) {
            if let Some(probe) = self.bounds.as_mut()
                && let Some(lines) = probe.on_state(vel, sim_time_s, at, Instant::now())
            {
                for l in lines {
                    tracing::info!(target: "probe", "{l}");
                }
            }
        }

        /// Every flight frame (game thread).
        pub fn in_flight(&mut self, f: InFlight) {
            if let Some(probe) = self.focus.as_mut() {
                probe.in_flight(focus_probe::FlightSample {
                    drone: f.drone,
                    held: f.character,
                    home: f.home,
                    ped: f.ped,
                    cell: f.cell,
                });
            }
        }
    }
}

#[cfg(not(feature = "dev-probes"))]
mod without_probes {
    use super::{InFlight, OnFoot};
    use crate::image::TitleImage;
    use glam::DVec3;

    /// No probes in this build.
    #[derive(Default)]
    pub struct DevProbes;

    impl DevProbes {
        /// Nothing to start (built without `dev-probes`).
        #[must_use]
        pub fn new() -> DevProbes {
            DevProbes
        }

        /// Nothing (built without `dev-probes`).
        #[inline]
        pub fn on_foot(&mut self, _: &TitleImage, _: OnFoot) {}

        /// Nothing (built without `dev-probes`).
        #[inline]
        pub fn takeoff(&mut self, _: &TitleImage) {}

        /// Nothing (built without `dev-probes`).
        #[inline]
        pub fn drone_state(&mut self, _: DVec3, _: f64, _: DVec3) {}

        /// Nothing (built without `dev-probes`).
        #[inline]
        pub fn in_flight(&mut self, _: InFlight) {}
    }
}

#[cfg(test)]
mod tests {
    /// The released mod carries no probe state at all.
    #[cfg(not(feature = "dev-probes"))]
    #[test]
    fn released_build_holds_no_probe() {
        assert_eq!(std::mem::size_of::<super::DevProbes>(), 0);
    }

    /// The developer's build holds the probes.
    #[cfg(feature = "dev-probes")]
    #[test]
    fn dev_build_holds_the_probes() {
        assert!(std::mem::size_of::<super::DevProbes>() > 0);
    }
}
