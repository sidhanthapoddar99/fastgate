//! Runtime write accounting for a single owned launcher.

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
        let (mode, before) = if let Some(before) = slice.and_then(HeldUnit::write_bytes) {
            (Source::Cgroup, before)
        } else {
            (Source::ProcessTree, process_writes("baseline")?)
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

    pub(super) fn exceeded(&self, slice: Option<&HeldUnit>) -> Result<Option<String>, String> {
        let after = match self.mode {
            Source::Cgroup => slice
                .and_then(HeldUnit::write_bytes)
                .ok_or_else(|| unavailable("the owned cgroup counter could not be read"))?,
            Source::ProcessTree => process_writes("poll")?,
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

fn process_writes(stage: &str) -> Result<u64, String> {
    fastgate_base::bounded_io::with_deadline(|| {
        tree::sample_writes().map_err(std::io::Error::other)
    })
    .map_err(|why| unavailable(format_args!("{stage}: {why}")))
}

fn unavailable(why: impl std::fmt::Display) -> String {
    format!("write cap cannot be measured: {why}")
}
