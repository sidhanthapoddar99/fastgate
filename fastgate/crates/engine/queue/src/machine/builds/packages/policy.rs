//! Compilers claim room first. Use the same threshold for pressure and shutdown.

use super::{Pool, Slot, disk, lock, parent, sum};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::Duration;

// A minute of compiler work keeps costly packages warm on return while
// avoiding repeated disk copies for packages that are cheap to rebuild.
pub(super) const SAVE_AFTER_US: u64 = 60 * 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outputs {
    #[default]
    NotesFirst,
    Never,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Policy {
    outputs: Outputs,
    minimum_us: Option<u64>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            outputs: Outputs::NotesFirst,
            minimum_us: Some(SAVE_AFTER_US),
        }
    }
}

pub(super) fn settings() -> io::Result<Policy> {
    #[cfg(feature = "test-queue")]
    if crate::Store::uses_private_fixture() {
        let get = |name| std::env::var_os(name).map(|s| s.to_string_lossy().into_owned());
        let seconds = get("FG_TEST_RAM_SECONDS");
        let outputs = get("FG_TEST_RAM_OUTPUTS");
        return parse(seconds.as_deref(), outputs.as_deref());
    }
    Ok(Policy::default())
}

#[cfg(any(test, feature = "test-queue"))]
pub(super) fn parse(seconds: Option<&str>, outputs: Option<&str>) -> io::Result<Policy> {
    let minimum_us = match seconds {
        None => Some(SAVE_AFTER_US),
        Some("never") => None,
        Some(n) => Some(
            n.parse::<u64>()
                .ok()
                .and_then(|s| s.checked_mul(1_000_000))
                .ok_or_else(|| io::Error::other("invalid FG_TEST_RAM_SECONDS"))?,
        ),
    };
    let outputs = match outputs {
        None | Some("notes-first") => Outputs::NotesFirst,
        Some("never") => Outputs::Never,
        _ => return Err(io::Error::other("invalid FG_TEST_RAM_OUTPUTS")),
    };
    Ok(Policy {
        outputs,
        minimum_us,
    })
}

/// Pass the choice to the compiler even when Cargo filters the environment.
pub fn outputs() -> io::Result<Outputs> {
    Ok(settings()?.outputs)
}

impl Policy {
    pub(super) fn keep(self, unit: &Slot, package_us: u64) -> bool {
        unit.output || (unit.work_us != 0 && self.minimum_us.is_some_and(|t| package_us >= t))
    }
}

impl Pool {
    /// Most recent use and cost of replacing the current sessions, grouped across
    /// the package's units. A live compiler protects its package.
    pub(super) fn activity(&self) -> std::collections::BTreeMap<String, (u64, u64)> {
        let mut ages = std::collections::BTreeMap::new();
        for slot in self.slots.values().filter(|slot| !slot.output) {
            let (age, work) = ages.entry(slot.package.clone()).or_insert((0u64, 0u64));
            *work = work.saturating_add(slot.work_us);
            *age = if slot.pending > 0 {
                u64::MAX
            } else {
                (*age).max(slot.stamp)
            };
        }
        ages
    }

    /// Save decisions use total package work. Carry it on one remaining
    /// dirty unit so a partial save cannot lower the value of its siblings
    /// on retry. A clean unit must never become dirty just for this.
    pub(super) fn carry_work(&mut self, package: &str, work: u64) {
        if let Some(unit) = self
            .slots
            .values_mut()
            .find(|s| !s.output && s.bytes != 0 && s.work_us != 0 && s.package == package)
        {
            unit.work_us = unit.work_us.saturating_add(work);
        }
    }

    /// Leave room for each measured note generation as well as its old
    /// copy. An in-flight reservation already covers the new generation.
    pub(super) fn headroom(&self) -> u64 {
        self.slots
            .values()
            .filter(|s| !s.output)
            .fold(0u64, |n, s| {
                n.saturating_add(
                    s.estimate
                        .saturating_add(s.estimate.div_ceil(2))
                        .saturating_sub(s.pending),
                )
            })
    }
}

/// Count successful compiler time against its unit while the writer still
/// has the pin. A published disk session supersedes this unit's RAM work.
pub fn compiled(path: &Path, elapsed: Option<Duration>) -> io::Result<()> {
    let payload = parent(parent(path)?)?;
    let bucket = parent(payload)?;
    let key = path.strip_prefix(payload).map_err(io::Error::other)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    let _lock = lock(bucket)?;
    let mut entry = disk::entry(bucket, boot)?;
    let Some(pool) = entry.packages.as_mut() else {
        return Ok(());
    };
    let Some(slot) = pool.slots.get_mut(key) else {
        return Ok(());
    };
    slot.work_us = match elapsed {
        // A new session replaces the previous one. Losing this session
        // can only require rebuilding the current version of the unit.
        Some(d) => u64::try_from(d.as_micros()).unwrap_or(u64::MAX).max(1),
        None => 0,
    };
    pool.clock = sum(pool.clock, 1)?;
    slot.stamp = pool.clock;
    disk::save(bucket, &entry)
}

#[test]
fn trial_threshold_accepts_whole_seconds_that_fit_in_microseconds() {
    let default = parse(None, None).unwrap();
    assert!(parse(None, Some("as-now")).is_err());
    assert_eq!(default.minimum_us, Policy::default().minimum_us);
    assert_eq!(default.outputs, Outputs::NotesFirst);
    for seconds in [0_u64, 1, 58, 59, 61, u64::MAX / 1_000_000] {
        let trial = parse(Some(&seconds.to_string()), None).unwrap();
        assert_eq!(trial.minimum_us, Some(seconds * 1_000_000));
    }
    for invalid in ["", "-1", "0.5", "60s", "18446744073710"] {
        assert!(parse(Some(invalid), None).is_err());
    }
    let never = parse(Some("never"), None).unwrap();
    assert_eq!(never.minimum_us, None);
}
