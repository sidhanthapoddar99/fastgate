//! The checkout fence and configuration shared by the runner and CTL's test worker.

pub(crate) mod ctl;
pub(super) mod declared;
use fastgate_cache::ordinary::SampleRate;
use fastgate_home::flock::FileLock;
use rustix::fs::{self, CWD, Mode, OFlags};
use std::{fs::File, io, path::Path};

pub(crate) const RATE: &str = "FASTGATE_CACHE_SAMPLE_BPS";

/// The lane of every credit from the ordinary results store. A pass there is keyed by declared or
/// traced inputs under a portable checkout root, with no certificate that the verdict depends on
/// nothing else.
pub(crate) const LANE: &str = "operational";

/// What a run says when it credits a target from the ordinary store: the `label` of the pass, the
/// run it came from, and its lane.
pub(crate) fn reused(label: &str, origin: &str) -> String {
    format!("reused a {label} passing result from run {origin} ({LANE} lane)")
}

pub(super) fn declared(loaded: &fastgate_config::Loaded, target: &str) -> bool {
    loaded
        .project
        .target
        .get(target)
        .is_some_and(|definition| definition.value.cache_inputs.is_some())
}

pub(crate) fn ambient_environment() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>
{
    environment_with_guarded_temp(std::env::var_os("FG_TEMP_CONTROL").is_some())
}

fn environment_with_guarded_temp(
    guarded_temp: bool,
) -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    keyed_environment(std::env::vars_os(), guarded_temp)
}

/// The variables of `vars` that key a pass. A lease's own variables are left out, but its slot
/// list stays. Under a guarded temporary folder, which `guarded_temp` says, the queue launcher gives
/// each job its own `TMPDIR` and `FG_TEMP_CONTROL`, so those are left out too.
pub(crate) fn keyed_environment(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    guarded_temp: bool,
) -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    vars.filter(move |(name, _)| {
        let name = name.to_str();
        // A lease with no named slots leaves an inherited slot value visible to the child.
        !name.is_some_and(|name| {
            name != fastgate_queue::SLOTS_ENV && fastgate_queue::LEASE_ENV_NAMES.contains(&name)
        })
            && !matches!(
                name,
                Some("FG_CTL_QUEUE_SESSION" | "_" | RATE)
            )
            && !(guarded_temp && matches!(name, Some("FG_TEMP_CONTROL" | "TMPDIR")))
    })
}

pub(crate) fn sample_rate() -> Result<SampleRate, &'static str> {
    match std::env::var(RATE) {
        Err(std::env::VarError::NotPresent) => Ok(SampleRate::DEFAULT),
        Ok(value) => value
            .parse()
            .ok()
            .and_then(SampleRate::from_basis_points)
            .ok_or("FASTGATE_CACHE_SAMPLE_BPS must be an integer from 0 to 10000"),
        Err(_) => Err("FASTGATE_CACHE_SAMPLE_BPS must be text"),
    }
}

pub(super) fn checkout(
    root: &Path,
    reuse: bool,
) -> Result<(Option<FileLock>, bool), crate::frame::spec::Failure> {
    let Ok(repo) = fastgate_git::Repo::open(root) else {
        return Ok((None, false));
    };
    if reuse && let Ok(lock) = checkout_lock(&repo.git_dir, true) {
        return Ok((Some(lock), true));
    }
    let lock = checkout_lock(&repo.git_dir, false).map_err(|_| {
        fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::run::CANNOT_START,
            "the checkout lock could not be shared with this run",
        )
    })?;
    Ok((Some(lock), false))
}

pub(crate) fn checkout_lock(git_dir: &Path, exclusive: bool) -> io::Result<FileLock> {
    let file = fs::openat(
        CWD,
        git_dir.join("ctl-gate.lock"),
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )
    .map(File::from)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the checkout lock is not a regular file"));
    }
    if exclusive {
        // A nested run inside CTL must not wait on CTL's own lock.
        FileLock::try_exclusive(file).map_err(io::Error::from)
    } else {
        file.try_lock_shared().map_err(io::Error::from)?;
        Ok(FileLock::from_locked(file))
    }
}

pub(crate) fn observation_fault(why: fastgate_observe::Unkeyable) -> String {
    use fastgate_observe::Unkeyable;
    match why {
        Unkeyable::UnsupportedOperation(operation) => format!("trace could not verify {operation}"),
        Unkeyable::IncompleteTrace => "the tracer could not account for the complete run".into(),
        Unkeyable::UnverifiedDescriptor => "the tracer saw an unidentified input descriptor".into(),
        Unkeyable::IoUring => "the tracer cannot see I/O submitted through io_uring".into(),
        Unkeyable::ForbiddenPath => "the tracer saw a private input".into(),
        Unkeyable::TracerUnavailable => "the supported strace recorder is unavailable".into(),
        Unkeyable::FinalizationTimedOut => {
            "the recorded inputs could not be checked in time".into()
        }
        _ => "the tracer could not verify the target's inputs".into(),
    }
}
