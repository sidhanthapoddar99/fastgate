//! The unit a whole run makes before any target, as its guard asks: on Linux a slice with swap
//! off through the user manager, its lease's when the run is all the lease holds, or with the guard off this process's own group; elsewhere the
//! lease's unit holds the run's memory, so the guard is planned against what the host's backend
//! can hold and the run makes no unit of its own.

use super::{Backend, Unit};
use crate::process::guard::{self, Guard};
#[cfg(target_os = "linux")]
use crate::process::placing::placing;
use fastgate_diag::Diagnostic;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

/// What a run asks of the unit it runs in.
pub struct RunAsk<'a> {
    pub guard: Guard,
    /// The lease's unit, which the run's unit nests in when the run is queued.
    pub lease: Option<&'a Unit>,
    pub run_id: &'a str,
    /// How long making the unit may take at most.
    pub budget: Duration,
    /// The run's scratch, which records the unit's claim before anything runs in it and is kept
    /// for recovery when a failed start may have left the unit behind.
    pub scratch: &'a crate::scratch::Scratch,
}

impl Backend {
    /// The run's unit, made before any target, with the warning a run with the guard off carries
    /// pushed to `diagnostics`. A guard the host cannot meet is refused before anything runs.
    #[cfg(target_os = "linux")]
    pub fn run_unit(
        ask: &RunAsk<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Option<Unit>> {
        #[cfg(any(test, feature = "test-isolation"))]
        if let Ok(fake @ Backend::Fake(_)) = Backend::host() {
            return fake_run_unit(fake, ask, diagnostics).map(Some);
        }
        linux_run_unit(ask, diagnostics).map(Some)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn run_unit(
        ask: &RunAsk<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Option<Unit>> {
        use crate::capabilities::{Asked, Declared, plan};
        let host = super::host::declared(true);
        plan(
            &Declared::lease(host.backend, host.memory_cap),
            &Asked::memory(),
            ask.guard,
        )
        .map_err(|refusal| guard::unavailable(&refusal.to_string()))?;
        if ask.guard == Guard::Off {
            diagnostics.push(Diagnostic::warning(
                &fastgate_diag::codes::run::NO_GUARD,
                "the run uses local process supervision without a required queue memory allocation",
            ));
        }
        let _ = (ask.lease, ask.run_id, ask.budget, ask.scratch);
        Ok(None)
    }
}

/// Until when systemd gets of `budget`, which is a target's limit and so can be an hour. One that does
/// not answer holds the run until `most` at most.
#[cfg(target_os = "linux")]
fn systemd_until(budget: Duration, most: Instant) -> Instant {
    let end = Instant::now().checked_add(budget);
    end.map_or(most, |end| end.min(most))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_silent_systemd_holds_no_run_for_the_limit_of_its_target() {
    let most = Instant::now() + Duration::from_secs(1_800);
    assert_eq!(systemd_until(Duration::from_secs(3_600), most), most);
    assert!(systemd_until(Duration::from_secs(3), most) < most);
}

/// With the guard on, a slice the user manager makes with swap off, whatever backend the host
/// picked, because only a slice holds the guard; with it off, this process's own group, once the
/// machine shows nothing it starts can swap.
#[cfg(target_os = "linux")]
fn linux_run_unit(
    ask: &RunAsk<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<Unit> {
    use super::spec::UnitSpec;
    use super::{Claim, group, systemd};
    match ask.guard {
        Guard::Required => {
            let record = |claim: &Claim<'_>| match claim {
                Claim::Slice(claim) => ask.scratch.record_slice(claim).map_err(|d| d.cause),
                Claim::Lease(dir) => ask.scratch.borrow_unit(dir),
                Claim::Handle(_) => Err("a guarded run records only its slice's claim".into()),
            };
            let create = |most| {
                let spec = UnitSpec::run(ask.run_id, systemd_until(ask.budget, most));
                Backend::Systemd(systemd::Driver).create(ask.lease, &spec, &record)
            };
            placing(create).map_err(|fault| {
                if fault.leaves_unit() {
                    ask.scratch.retain_for_recovery();
                }
                guard::unavailable(fault.why())
            })
        }
        Guard::Off => {
            let verified = guard::verify_no_swap()?;
            // A group is made at once, so its deadline is now.
            let spec = UnitSpec::run(ask.run_id, std::time::Instant::now()).swap_inherited();
            let unit = Backend::Group(group::Driver)
                .create(None, &spec, &|_| Ok(()))
                .map_err(|fault| guard::unavailable(fault.why()))?;
            diagnostics.push(guard::off_warning(&verified));
            Ok(unit)
        }
    }
}

/// A test build's fake run unit, which the targets' fake homes nest in. Swap is the imitated
/// platform's, so with the guard off the spec leaves it inherited and nothing of the real host is
/// read.
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
fn fake_run_unit(
    fake: &Backend,
    ask: &RunAsk<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<Unit> {
    use super::spec::UnitSpec;
    let deadline = std::time::Instant::now() + ask.budget;
    let spec = UnitSpec::run(ask.run_id, deadline);
    let spec = match ask.guard {
        Guard::Required => spec,
        Guard::Off => spec.swap_inherited(),
    };
    let unit = fake.create(None, &spec, &|_| Ok(())).map_err(|fault| {
        if fault.leaves_unit() {
            ask.scratch.retain_for_recovery();
        }
        guard::unavailable(fault.why())
    })?;
    if ask.guard == Guard::Off {
        diagnostics.push(guard::off_warning("the fake backend imitates the host"));
    }
    Ok(unit)
}
