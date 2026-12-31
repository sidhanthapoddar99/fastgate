//! Explain the process's CPU limit without changing the queue's grant.

use super::{affinity, cgroup, cpu_ticks, own_threads};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum By {
    Affinity,
    CpuSet,
    Quota,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub threads: u32,
    pub of: u32,
    pub by: By,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.by {
            By::Affinity => "CPU affinity of the command that started it, as taskset sets it",
            By::CpuSet => "the CPU set of its container or cgroup",
            By::Quota => "the CPU quota of its container or cgroup",
        };
        write!(
            f,
            "may use only {} of {} cores ({why})",
            self.threads, self.of
        )
    }
}

/// Affinity, CPU set and quota are facts of the real computer; on a played test machine they
/// say nothing unless a test asks for the host's limits explicitly.
fn live() -> bool {
    matches!(crate::Probe::configured(), crate::Probe::Live) || host_limits_requested()
}

fn host_limits_requested() -> bool {
    cfg!(feature = "test-machine")
        && crate::Store::uses_private_fixture()
        && std::env::var_os(crate::probe::TEST_HOST_LIMITS_ENV).is_some_and(|value| value == "1")
}

/// The limit this command inherited, as seen at the first request. `None` on a played test
/// machine, because host affinity and cgroups say nothing about a fake capacity.
pub fn limit() -> Option<Limit> {
    static OWN: OnceLock<Option<Limit>> = OnceLock::new();
    if !live() {
        return None;
    }
    *OWN.get_or_init(|| {
        let mask = u32::try_from(affinity::own().len()).ok()?;
        if mask == 0 {
            return None;
        }
        let threads = own_threads().ok()?;
        let of = cpu_ticks().ok()?.cpus;
        let set = (threads == mask && threads < of).then(cpu_set).flatten();
        classify(threads, of, mask, set)
    })
}

/// The cores `pid` may run on and the real computer's online cores, without guessing at its CPU
/// quota. `None` on a played test machine, or when the process cannot be inspected.
pub fn process_cores(pid: u32) -> Option<(u32, u32)> {
    if !live() {
        return None;
    }
    let allowed = affinity::mask_threads(pid)?;
    let online = cpu_ticks().ok()?.cpus;
    Some((allowed, online))
}

fn cpu_set() -> Option<u32> {
    cores_of(&cgroup::own().ok()?)
}

/// The cores of the nearest group from `dir` up that names them. A group whose parent gives it no
/// `cpuset` controller has no such file, but the parent's set binds it all the same.
fn cores_of(dir: &Path) -> Option<u32> {
    let file = |dir: &Path| std::fs::read_to_string(dir.join("cpuset.cpus.effective")).ok();
    let list = dir.ancestors().find_map(file)?;
    u32::try_from(affinity::parse_list(&list)?.len()).ok()
}

fn classify(threads: u32, of: u32, mask: u32, set: Option<u32>) -> Option<Limit> {
    if threads == 0 || threads >= of || threads > mask {
        return None;
    }
    let by = if threads < mask {
        By::Quota
    } else if set == Some(mask) {
        By::CpuSet
    } else {
        By::Affinity
    };
    Some(Limit { threads, of, by })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_without_a_cpu_set_of_its_own_has_that_of_the_group_above() {
        let above = tempfile::tempdir().unwrap();
        let own = above.path().join("run.scope");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(above.path().join("cpuset.cpus.effective"), "0-3,8\n").unwrap();
        assert_eq!(cores_of(&own), Some(5));
        std::fs::write(own.join("cpuset.cpus.effective"), "2\n").unwrap();
        assert_eq!(cores_of(&own), Some(1));
    }

    #[test]
    fn the_tightest_cpu_limit_explains_the_threads_a_command_can_use() {
        assert_eq!(classify(32, 32, 32, Some(32)), None);
        assert_eq!(classify(4, 32, 0, None), None);
        for (mask, set, by) in [
            (4, Some(32), By::Affinity),
            (4, None, By::Affinity),
            (4, Some(4), By::CpuSet),
            (8, Some(8), By::Quota),
        ] {
            let expected = Limit {
                threads: 4,
                of: 32,
                by,
            };
            assert_eq!(classify(4, 32, mask, set), Some(expected));
        }
    }
}
