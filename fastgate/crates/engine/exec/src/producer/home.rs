//! Where one target's, part's or case's producers run: made from the run's unit, it starts each
//! producer inside that unit before its workload runs, ends the unit's processes at a cap, proves
//! the unit empty to its backend's bar, and reads what the unit measured. One arm per backend;
//! each arm lives in its own file and offers the same calls.

#[cfg(not(target_os = "linux"))]
use super::{Exited, Gate, Producer, Retired, Sharing, Spec};
use super::{Placement, Sample};
use crate::isolation::Unit;
use crate::process::Retire;
use std::time::{Duration, Instant};

#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
mod fake;
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub use fake::{FAKE_CPU_USEC, FAKE_PEAK, placement_of};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use crate::isolation::systemd::scope::Slice;
#[cfg(target_os = "linux")]
pub use linux::{cases_apart, slice_cpu};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "linux"))]
mod unsliced;
#[cfg(not(target_os = "linux"))]
pub use unsliced::{Slice, cases_apart, slice_cpu};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::end_all as end_jobs;
#[cfg(all(test, windows))]
pub(crate) use windows::end_each as end_these_jobs;

/// The words and settings one producer starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composed {
    pub words: Vec<String>,
    pub environment: Vec<(String, String)>,
    /// Inherited environment variables removed before applying `environment`.
    pub removed: Vec<String>,
    /// The producer gets only `environment`, nothing of this process's own.
    pub isolated: bool,
    /// As [`Spec::low`] says.
    pub low: bool,
}

/// Why a producer's start could not be composed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposeFault {
    /// An isolated start names a variable a shell cannot set.
    InvalidIsolatedName,
    /// The startup prefix could not be made.
    Prefix(String),
}

/// How a home's producers retired, before their units' kill evidence is read: every fault
/// in the order it was met, and whether every leader was reaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub retire: Retire,
    pub faults: Vec<String>,
    pub reaped: bool,
}

/// Where producers run, made from the run's unit.
pub struct Home {
    os: HomeOs,
}

enum HomeOs {
    /// A systemd target slice, or the subreaped process groups of a run with the guard off.
    #[cfg(target_os = "linux")]
    Linux(linux::LinuxHome),
    /// A fake backend's target unit, boxed because only tests make one and it is the largest arm.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake(Box<fake::FakeHome>),
    /// A target Job nested in the run's Job.
    #[cfg(windows)]
    Job(windows::JobHome),
    /// A target process group in the run's session.
    #[cfg(target_os = "macos")]
    Darwin(macos::DarwinHome),
}

/// Calls the same method on whichever arm the home is.
macro_rules! each_arm {
    ($home:expr, $arm:ident => $body:expr) => {
        match $home {
            #[cfg(target_os = "linux")]
            HomeOs::Linux($arm) => $body,
            #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
            HomeOs::Fake($arm) => $body,
            #[cfg(windows)]
            HomeOs::Job($arm) => $body,
            #[cfg(target_os = "macos")]
            HomeOs::Darwin($arm) => $body,
        }
    };
}

#[cfg(all(test, windows))]
impl Home {
    /// The Job this home holds, and whether a stop of the whole process would find it.
    pub(crate) fn held_job(&self) -> Option<(std::sync::Arc<Unit>, bool)> {
        let HomeOs::Job(home) = &self.os;
        home.held_job()
    }

    /// A home whose Job could not be made, because of `why`.
    pub(crate) fn unmade(why: &str) -> Home {
        Home {
            os: HomeOs::Job(windows::JobHome::unmade(why)),
        }
    }
}

impl Home {
    /// The home of target `index`, or of its `part`, inside the run's unit; `None` when the run
    /// has no unit that holds its targets apart. `grace` is how long a tree may outlive its leader.
    pub fn target(
        run: Option<&Unit>,
        index: usize,
        part: Option<usize>,
        grace: Duration,
    ) -> Option<Home> {
        let run = run?;
        #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
        if let Some(fake) = fake::FakeHome::target(run, index, part, grace) {
            return Some(Home {
                os: HomeOs::Fake(Box::new(fake)),
            });
        }
        #[cfg(target_os = "linux")]
        return linux::LinuxHome::target(run, index, part, grace).map(|os| Home {
            os: HomeOs::Linux(os),
        });
        #[cfg(windows)]
        return windows::JobHome::target(run, index, part, grace).map(|os| Home {
            os: HomeOs::Job(os),
        });
        #[cfg(target_os = "macos")]
        return macos::DarwinHome::target(run, index, part, grace).map(|os| Home {
            os: HomeOs::Darwin(os),
        });
    }

    /// A case's home inside this one, made before `deadline`.
    pub fn case(&self, index: usize, deadline: Instant) -> Result<Home, String> {
        each_arm!(&self.os, arm => arm.case(index, deadline).map(|os| Home { os: os.into() }))
    }

    /// How a producer started here is shown placed before its workload runs.
    pub fn placement(&self) -> Placement {
        each_arm!(&self.os, arm => arm.placement())
    }

    /// Starts one producer, placed in this home before its workload runs.
    #[cfg(not(target_os = "linux"))]
    pub fn start(&self, spec: &Spec<'_>, gate: &mut Gate<'_>) -> fastgate_diag::Result<Producer> {
        fastgate_base::trace::observe_words(spec.argv);
        each_arm!(&self.os, arm => arm.start(spec, gate))
    }

    /// Ends every process of this home: at the cap, or when leftovers hold output past the grace.
    pub fn kill(&self) -> Result<(), String> {
        each_arm!(&self.os, arm => arm.kill())
    }

    /// [`Home::kill`], for a producer that is stopped while its target goes on: the home's unit
    /// stays where its backend would end it too. A unit that is being stopped takes no new process,
    /// so the target's next one could not start in it.
    pub fn empty(&self) -> Result<(), String> {
        match &self.os {
            #[cfg(target_os = "linux")]
            HomeOs::Linux(home) => home.empty(),
            #[allow(unreachable_patterns)]
            _ => self.kill(),
        }
    }

    /// Asks every process of this home to end without waiting, returning `true` when the platform
    /// sent a polite stop or `false` when it has none (so the caller escalates to [`Home::kill`]).
    pub fn request_polite_stop(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let HomeOs::Darwin(home) = &self.os;
            home.request_polite_stop()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Reaps `exited`, then proves the home empty to its backend's bar.
    #[cfg(not(target_os = "linux"))]
    pub fn retire(&self, exited: Vec<Exited>, sharing: Sharing) -> Retired {
        each_arm!(&self.os, arm => arm.retire(exited, sharing))
    }

    /// As [`Home::retire`], overriding the post-exit retirement grace where the platform has one.
    #[cfg(not(target_os = "linux"))]
    pub fn retire_within(
        &self,
        exited: Vec<Exited>,
        sharing: Sharing,
        grace: Option<Duration>,
    ) -> Retired {
        match (&self.os, grace) {
            #[cfg(target_os = "macos")]
            (HomeOs::Darwin(home), Some(grace)) => home.retire_within(exited, sharing, grace),
            _ => self.retire(exited, sharing),
        }
    }

    /// Only launchers with a target log can report a retired MSVC helper.
    /// Probes and individual test cases keep ordinary retirement.
    pub fn for_launcher(self) -> Self {
        #[cfg(windows)]
        {
            let HomeOs::Job(mut home) = self.os;
            home.watch_linkers();
            Self {
                os: HomeOs::Job(home),
            }
        }
        #[cfg(not(windows))]
        self
    }

    /// The last helper a backend recognized and ended without losing any work.
    pub fn take_retirement_note(&self) -> Option<String> {
        #[cfg(windows)]
        {
            let HomeOs::Job(home) = &self.os;
            home.watch.as_ref()?.take_note()
        }
        #[cfg(not(windows))]
        None
    }

    /// What the home measured of its producers.
    pub fn sample(&self) -> Sample {
        each_arm!(&self.os, arm => arm.sample())
    }

    /// The home's CPU counter now.
    pub fn cpu(&self) -> super::Cpu {
        each_arm!(&self.os, arm => arm.cpu())
    }
}
