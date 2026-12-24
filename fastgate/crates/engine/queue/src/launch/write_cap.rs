//! Runtime write accounting for a single owned launcher.

use crate::machine::handoff::Payload;
use crate::machine::units::group::tree;
use crate::scope::HeldUnit;

pub(super) const EXCEEDED: &str = "write cap exceeded";

pub(super) struct Meter {
    limit: u64,
    before: u64,
    mode: Source,
}

enum Source {
    Cgroup,
    ProcessTree,
}

impl Meter {
    pub(super) fn start(limit: u64, slice: Option<&HeldUnit>) -> Result<Self, String> {
        let (mode, before) = if let Some(before) = slice.and_then(|unit| unit.write_bytes().ok()) {
            (Source::Cgroup, before)
        } else {
            (Source::ProcessTree, process_writes("baseline", false)?)
        };
        Ok(Self {
            limit,
            before,
            mode,
        })
    }

    pub(super) fn mode(&self) -> &'static str {
        match self.mode {
            Source::Cgroup => "enforced",
            Source::ProcessTree => "sampled",
        }
    }

    /// The last check has no payload. The supervisor has waited for it.
    pub(super) fn exceeded(
        &self,
        slice: Option<&HeldUnit>,
        payload: Option<&mut Payload>,
    ) -> Result<Option<String>, String> {
        let after = match self.mode {
            Source::Cgroup => slice
                .ok_or_else(|| unavailable("the run's own cgroup is not known"))?
                .write_bytes()
                .map_err(|why| {
                    unavailable(format_args!(
                        "the owned cgroup counter could not be read: {why}"
                    ))
                })?,
            Source::ProcessTree => match payload {
                Some(child) => sample_payload(child, || process_writes("poll", false))?,
                None => process_writes("final", true)?,
            },
        };
        // Reaping during a proc sample can temporarily lower the sum, so it may still be
        // below baseline on a partial pass. The pinned cgroup counter must remain monotonic.
        let written = match self.mode {
            Source::Cgroup => after
                .checked_sub(self.before)
                .ok_or_else(|| unavailable("the cgroup counter dropped below its baseline"))?,
            Source::ProcessTree => after.saturating_sub(self.before),
        };
        Ok((written > self.limit)
            .then(|| format!("{EXCEEDED}: observed {written} bytes, limit {}", self.limit)))
    }
}

fn process_writes(stage: &str, final_read: bool) -> Result<u64, String> {
    fastgate_base::bounded_io::with_deadline(move || {
        tree::sample_writes(final_read).map_err(std::io::Error::other)
    })
    .map_err(|why| unavailable(format_args!("{stage}: {why}")))
}

fn unavailable(why: impl std::fmt::Display) -> String {
    format!("write cap cannot be measured: {why}")
}

/// A pidfd reports exit without reaping. Transfer an exited worker's
/// writes into the launcher before sampling. Child caches the original
/// status for the supervisor's final wait and never blocks on a live run.
fn sample_payload<T>(
    child: &mut Payload,
    sample: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    child
        .try_wait()
        .map_err(|why| unavailable(format_args!("wait before sampling: {why}")))?;
    sample()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};

    #[test]
    fn the_worker_is_reaped_before_sampling_and_its_original_status_is_kept() {
        let mut child =
            fastgate_base::launch::spawn(std::process::Command::new("sh").args(["-c", "exit 23"]))
                .unwrap();
        let pid = Pid::from_child(&child);
        waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        )
        .unwrap()
        .unwrap();
        let reaped_at_read = sample_payload(&mut child, || {
            Ok(fastgate_base::reaper::retired(WaitId::Pid(pid)))
        })
        .unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(23));
        assert!(
            reaped_at_read,
            "the launcher still had an unreaped child at the write sample"
        );
    }
}
