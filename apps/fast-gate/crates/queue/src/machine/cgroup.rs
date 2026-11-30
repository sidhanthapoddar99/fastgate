//! The cgroups above a process: which of them limit its memory, the room each leaves now, and the
//! limits a run's scope must carry when its slice sits outside them. A limit file that cannot be
//! read is an error, never "no limit": admission would then pass on evidence it does not have.

use super::{CGROUP_ROOT, cgroup_dir, parse, unreadable};
use std::path::{Path, PathBuf};

/// A cgroup's memory limit and its raw current use. Independent cache readings cannot
/// safely free admission room, since they may describe a different allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CgroupMemory {
    pub max: u64,
    pub used: u64,
}

impl CgroupMemory {
    /// The memory the limit leaves free now.
    pub fn room(&self) -> u64 {
        self.max.saturating_sub(self.used)
    }
}

/// The cgroup's configured limit, independent of current occupancy.
pub(crate) fn memory_max(dir: &Path) -> fast_gate_diag::Result<Option<u64>> {
    let file = dir.join("memory.max");
    let Some(text) = read_opt(&file)? else {
        return Ok(None);
    };
    parse::limit(&text).ok_or_else(|| unreadable(&file, "not a limit"))
}

/// The memory limit of the cgroup at `dir` and its use now. `None` when it sets no limit, has no
/// memory controller, or is gone.
pub fn memory(dir: &Path) -> fast_gate_diag::Result<Option<CgroupMemory>> {
    let Some(max) = memory_max(dir)? else {
        return Ok(None);
    };
    // Once a finite limit is read, its use must be read too: a limit whose use is unknown is not
    // "no limit".
    let current_file = dir.join("memory.current");
    let current = read_needed(&current_file)?;
    let current =
        parse::count(&current).ok_or_else(|| unreadable(&current_file, "not a byte count"))?;
    let stat_file = dir.join("memory.stat");
    let stat = read_needed(&stat_file)?;
    parse::keyed(&stat, "inactive_file")
        .ok_or_else(|| unreadable(&stat_file, "no `inactive_file`"))?;
    Ok(Some(CgroupMemory { max, used: current }))
}

/// Reject a grant that no longer fits the current maximum of a recorded ancestor.
pub(crate) fn verify_grant(bounds: &[PathBuf], grant: u64) -> fast_gate_diag::Result<()> {
    for path in bounds {
        if let Some(memory) = memory(path)?
            && grant > memory.max
        {
            let what = format!(
                "the grant of {} exceeds {}'s current limit of {}",
                crate::bytes(grant),
                path.display(),
                crate::bytes(memory.max)
            );
            return Err(Box::new(fast_gate_diag::Diagnostic::error(
                &fast_gate_diag::codes::queue::NEVER_FITS,
                what,
            )));
        }
    }
    Ok(())
}

/// The CPU quota of the cgroup at `dir`, as a percentage of one CPU rounded up, or `None` when it
/// sets none, has no CPU controller, or is gone.
pub fn cpu_quota(dir: &Path) -> fast_gate_diag::Result<Option<u64>> {
    let file = dir.join("cpu.max");
    let Some(text) = read_opt(&file)? else {
        return Ok(None);
    };
    let mut words = text.split_whitespace();
    let (quota, period) = (words.next(), words.next().map(str::parse::<u64>));
    match (quota, period) {
        (Some("max"), Some(Ok(_))) => Ok(None),
        (Some(q), Some(Ok(period))) if period > 0 => {
            let quota: u64 = q.parse().map_err(|_| unreadable(&file, "not a quota"))?;
            Ok(Some((quota * 100).div_ceil(period)))
        }
        _ => Err(unreadable(&file, "not `<quota> <period>`")),
    }
}

/// The cgroup folder this process runs in.
pub fn own() -> fast_gate_diag::Result<PathBuf> {
    let file = Path::new("/proc/self/cgroup");
    let text = crate::bounded_io::text(file).map_err(|e| unreadable(file, &e.to_string()))?;
    let rel = parse::cgroup_path(&text).ok_or_else(|| unreadable(file, "no cgroup v2 line"))?;
    Ok(cgroup_dir(rel))
}

/// `dir` and every cgroup above it, up to the root, deepest first.
pub fn ancestors(dir: &Path) -> Vec<PathBuf> {
    let root = Path::new(CGROUP_ROOT);
    dir.ancestors()
        .take_while(|d| d.starts_with(root))
        .map(Path::to_path_buf)
        .collect()
}

/// The cgroups above this process, its own included, deepest first: every one, limited now or
/// not, so a limit set on one later still counts the runs under it.
pub fn bounds() -> fast_gate_diag::Result<Vec<PathBuf>> {
    Ok(ancestors(&own()?))
}

/// The first cgroup above `own` and not above `slice` that limits memory or CPU, or `None`. A run
/// whose slice sits beside such a cgroup would escape its limit, and a copy of the limit on each
/// run's scope would let the caller and its runs together use it several times over.
pub fn limit_outside(own: &Path, slice: &Path) -> fast_gate_diag::Result<Option<PathBuf>> {
    for dir in ancestors(own).into_iter().filter(|d| !slice.starts_with(d)) {
        if memory(&dir)?.is_some() || cpu_quota(&dir)?.is_some() {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// A file's text, which must be there.
fn read_needed(file: &Path) -> fast_gate_diag::Result<String> {
    read_opt(file)?.ok_or_else(|| unreadable(file, "it is missing beside a finite `memory.max`"))
}

/// A file's text, or `None` when it is not there.
fn read_opt(file: &Path) -> fast_gate_diag::Result<Option<String>> {
    match crate::bounded_io::text(file) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(file, &e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp");
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).expect("write");
        }
        dir
    }

    #[test]
    fn admission_does_not_credit_a_separately_read_cache_sample() {
        let g = group(&[
            ("memory.max", "1000\n"),
            ("memory.current", "900\n"),
            ("memory.stat", "anon 300\ninactive_file 500\n"),
        ]);
        let m = memory(g.path()).expect("reads").expect("a limit");
        assert_eq!((m.max, m.used, m.room()), (1000, 900, 100));
        let free = group(&[("memory.max", "max\n")]);
        assert_eq!(memory(free.path()).expect("reads"), None);
        assert_eq!(memory(&g.path().join("gone")).expect("reads"), None);
    }

    #[test]
    fn a_limit_that_cannot_be_read_is_an_error_not_no_limit() {
        let bad = group(&[("memory.max", "lots\n")]);
        assert!(memory(bad.path()).is_err());
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir(dir.path().join("memory.max")).expect("a folder in its place");
        assert!(
            memory(dir.path()).is_err(),
            "a read error is not an absent limit"
        );
        let no_stat = group(&[
            ("memory.max", "1000\n"),
            ("memory.current", "900\n"),
            ("memory.stat", "anon 300\n"),
        ]);
        assert!(memory(no_stat.path()).is_err());
    }

    #[test]
    fn a_finite_limit_whose_use_is_missing_is_an_error_not_no_limit() {
        let no_current = group(&[
            ("memory.max", "1000\n"),
            ("memory.stat", "inactive_file 0\n"),
        ]);
        assert!(
            memory(no_current.path()).is_err(),
            "memory.current is missing"
        );
        let no_stat = group(&[("memory.max", "1000\n"), ("memory.current", "9\n")]);
        assert!(memory(no_stat.path()).is_err(), "memory.stat is missing");
    }

    #[test]
    fn every_cgroup_above_is_a_bound_limited_now_or_not() {
        let own = own().expect("a cgroup v2 line");
        assert_eq!(bounds().expect("reads"), ancestors(&own));
    }

    #[test]
    fn a_cpu_quota_reads_as_a_percentage() {
        let half = group(&[("cpu.max", "50000 100000\n")]);
        assert_eq!(cpu_quota(half.path()).expect("reads"), Some(50));
        let none = group(&[("cpu.max", "max 100000\n")]);
        assert_eq!(cpu_quota(none.path()).expect("reads"), None);
        let bad = group(&[("cpu.max", "half\n")]);
        assert!(cpu_quota(bad.path()).is_err());
    }

    #[test]
    fn this_process_reads_its_bounds() {
        let own = own().expect("a cgroup v2 line");
        assert!(
            ancestors(&own)
                .last()
                .is_some_and(|r| r == Path::new(CGROUP_ROOT))
        );
        bounds().expect("the cgroup chain reads");
    }
}
