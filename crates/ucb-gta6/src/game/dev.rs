// SPDX-License-Identifier: GPL-3.0-or-later
//! The developer's probes, built only with the `dev-probes` feature
//! (`tools\install.ps1 -Dev`): the collision probe, the readers' trace and the settings diff,
//! each enabled by the probe file (`ucb-gta6-probe.txt` next to the mod) and its lines. They
//! read the game to re-establish addresses and structures after a game update
//! (`docs/re-notes.md`).
//!
//! Without the feature, [`DevProbes`] is an empty type whose calls do nothing: the released
//! mod holds none of them.

/// The character on foot, for the probes.
#[derive(Clone, Copy, Debug)]
pub struct OnFoot {
    /// The `CPed`.
    pub ped: usize,
}

#[cfg(feature = "dev-probes")]
pub use with_probes::DevProbes;
#[cfg(not(feature = "dev-probes"))]
pub use without_probes::DevProbes;

/// What the probe file asks for, from its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// Line `trace-readers`: the readers' trace.
    pub trace: bool,
    /// Line `settings-diff`: the settings diff.
    pub settings_diff: bool,
}

impl Asked {
    /// The probes the file's lines name.
    #[must_use]
    pub fn from_text(text: &str) -> Asked {
        let has = |line: &str| text.lines().any(|l| l.trim() == line);
        Asked {
            trace: has("trace-readers"),
            settings_diff: has("settings-diff"),
        }
    }
}

#[cfg(feature = "dev-probes")]
mod with_probes {
    use super::{Asked, OnFoot};
    use crate::game::bounds_probe;
    #[cfg(windows)]
    use crate::game::{read_trace, settings_diff};
    use crate::image::TitleImage;
    use glam::DVec3;
    use std::time::Instant;

    /// The probes of this session.
    #[derive(Default)]
    pub struct DevProbes {
        bounds: Option<bounds_probe::Probe>,
        bounds_checked: bool,
        /// The probe file's lines, read once (`None`: not read yet).
        asked: Option<Asked>,
        /// First seen on foot (the readers' trace waits for the character to settle).
        on_foot_since: Option<Instant>,
    }

    impl DevProbes {
        /// No probe started yet (each starts when first needed, if the probe file asks).
        #[must_use]
        pub fn new() -> DevProbes {
            DevProbes::default()
        }

        /// The probe file's lines (read the first time; nothing asked without the file).
        fn asked(&mut self) -> Asked {
            *self.asked.get_or_insert_with(|| {
                let text = crate::runner::own_dll()
                    .map(|dll| dll.with_file_name(bounds_probe::PROBE_FILE))
                    .and_then(|f| std::fs::read_to_string(f).ok());
                let asked = text.as_deref().map(Asked::from_text).unwrap_or_default();
                if text.is_some() {
                    tracing::info!(target: "probe", "probe file: {asked:?}");
                }
                asked
            })
        }

        /// Every frame on foot (game thread).
        #[cfg_attr(not(windows), allow(unused_variables))]
        pub fn on_foot(&mut self, image: &TitleImage, f: OnFoot) {
            let since = *self.on_foot_since.get_or_insert_with(Instant::now);
            let asked = self.asked();
            if asked.settings_diff {
                #[cfg(windows)]
                settings_diff::poll(image);
            }
            if asked.trace {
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
    }
}

#[cfg(not(feature = "dev-probes"))]
mod without_probes {
    use super::OnFoot;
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
    }
}

#[cfg(test)]
mod tests {
    use super::Asked;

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

    #[test]
    fn probe_file_lines() {
        assert_eq!(Asked::from_text(""), Asked::default());
        assert_eq!(
            Asked::from_text("  trace-readers \r\nsettings-diff\n"),
            Asked {
                trace: true,
                settings_diff: true
            }
        );
        assert_eq!(
            Asked::from_text("# trace-readers\nsettings-diff-later"),
            Asked::default()
        );
    }
}
