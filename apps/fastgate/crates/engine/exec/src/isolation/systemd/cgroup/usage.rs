//! What a cgroup holds now: its memory, its peak and its CPU time.

use fastgate_base::kernel_files;
use serde::Serialize;
use std::path::Path;

/// What a cgroup holds now: its memory, its peak and its CPU time. `None` once the cgroup is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Bytes in use that the kernel cannot simply drop: `memory.current` less the inactive page
    /// cache, which it gives back on demand. A build that reads gigabytes of files is not charged
    /// for keeping them cached.
    pub memory: u64,
    /// `memory.peak`, which counts cache too: an upper bound.
    pub peak: Option<u64>,
    pub cpu_usec: Option<u64>,
}

/// Reads the usage of the cgroup at `dir`.
pub fn read(dir: &Path) -> Option<Usage> {
    usage_with(|name| fastgate_base::bounded_io::text(&dir.join(name)).ok())
}

/// The usage of a cgroup whose identity the caller holds. A lost optional sample is discarded.
pub fn from_pin(group: &rustix::fd::OwnedFd) -> Option<Usage> {
    let group = group.try_clone().ok()?;
    fastgate_base::bounded_io::with_deadline(move || {
        Ok(usage_with(|name| {
            super::retirement_file_now(&group, name).ok().flatten()
        }))
    })
    .ok()
    .flatten()
}

fn usage_with(read: impl Fn(&str) -> Option<String>) -> Option<Usage> {
    let before = kernel_files::count(&read("memory.current")?)?;
    let inactive = kernel_files::keyed(&read("memory.stat")?, "inactive_file")?;
    let after = kernel_files::count(&read("memory.current")?)?;
    // If memory grew or shrank while reading the cache, keep the larger observation.
    let memory = before.max(after).saturating_sub(inactive);
    let peak = read("memory.peak").and_then(|t| kernel_files::count(&t));
    let cpu_usec = read("cpu.stat").and_then(|t| kernel_files::cpu_usage_usec(&t));
    Some(Usage {
        memory,
        peak,
        cpu_usec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_sample_needs_both_current_and_reclaimable_cache() {
        let dir = tempfile::tempdir().expect("temp");
        let current = dir.path().join("memory.current");
        let stat = dir.path().join("memory.stat");
        std::fs::write(&current, "1234").expect("current");
        assert!(read(dir.path()).is_none());
        std::fs::write(&stat, "file 100").expect("incomplete cache stats");
        assert!(read(dir.path()).is_none());
        std::fs::write(&stat, "inactive_file 100").expect("complete cache stats");
        assert_eq!(read(dir.path()).expect("sample").memory, 1134);
        std::fs::remove_file(current).expect("gone");
        assert!(read(dir.path()).is_none());
    }
}
