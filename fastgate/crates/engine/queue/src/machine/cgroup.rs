//! The cgroups above a process: which of them limit its memory, the room each leaves now, and the
//! limits a run's scope must carry when its slice sits outside them. A limit file that cannot be
//! read is an error, never "no limit": admission would then pass on evidence it does not have.

use super::{CGROUP_ROOT, unreadable};
use fastgate_base::kernel_files;
use fastgate_schedule::model::CgroupMemory;
use std::path::{Path, PathBuf};

use crate::machine::units::Pin;
use crate::machine::units::systemd::{membership, memory_sample};
pub(crate) use membership::prove as prove_membership;

/// The cgroup's configured limit, independent of current occupancy.
pub(crate) fn memory_max(dir: &Path) -> fastgate_diag::Result<Option<u64>> {
    let file = dir.join("memory.max");
    let Some(text) = read_opt(&file)? else {
        return Ok(None);
    };
    kernel_files::limit(&text).ok_or_else(|| unreadable(&file, "not a limit"))
}

/// The memory limit of the cgroup at `dir` and its use now. `None` when it sets no limit, has no
/// memory controller, or is gone.
pub fn memory(dir: &Path) -> fastgate_diag::Result<Option<CgroupMemory>> {
    let path = dir.to_owned();
    fastgate_base::bounded_io::with_deadline(move || memory_sample::read(&path))
        .map(|reading| reading.map(limit_and_use))
        .map_err(|why| unreadable(dir, &why.to_string()))
}

fn limit_and_use(reading: fastgate_exec::isolation::types::MemoryReading) -> CgroupMemory {
    CgroupMemory {
        max: reading.max,
        used: reading.used,
    }
}

pub(crate) fn cache_estimate(dir: &Path) -> Option<u64> {
    let path = dir.to_owned();
    fastgate_base::bounded_io::with_deadline(move || memory_sample::estimate(&path))
        .ok()
        .flatten()
        .map(|(_, credit)| credit)
}

pub(crate) fn child_capacity(
    parent: Pin,
    grant: u64,
    children: Vec<(Pin, u64, usize)>,
) -> std::io::Result<u64> {
    fastgate_base::bounded_io::with_deadline(move || {
        memory_sample::capacity(&parent, grant, &children)
    })
}

/// The largest independent request the parent can fit after sibling grants retire.
pub(crate) fn child_upper_bound(
    parent: Pin,
    grant: u64,
    caller: Option<PathBuf>,
    supervisor_scope: Option<PathBuf>,
) -> std::io::Result<u64> {
    fastgate_base::bounded_io::with_deadline(move || {
        memory_sample::upper_bound(
            &parent,
            grant,
            caller.as_deref(),
            supervisor_scope.as_deref(),
        )
    })
}

/// Reject a grant that no longer fits the current maximum of a recorded ancestor.
pub(crate) fn verify_grant(bounds: &[PathBuf], grant: u64) -> fastgate_diag::Result<()> {
    for path in bounds {
        if let Some(memory) = memory(path)?
            && grant > memory.max
        {
            let what = format!(
                "the grant of {} exceeds {}'s current limit of {}",
                fastgate_base::format::bytes(grant),
                path.display(),
                fastgate_base::format::bytes(memory.max)
            );
            return Err(Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::queue::NEVER_FITS,
                what,
            )));
        }
    }
    Ok(())
}

/// The CPU quota of the cgroup at `dir`, as a percentage of one CPU rounded up, or `None` when it
/// sets none, has no CPU controller, or is gone.
pub fn cpu_quota(dir: &Path) -> fastgate_diag::Result<Option<u64>> {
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

/// The highest memory the cgroup at `dir` has held, from its `memory.peak`.
#[cfg(target_os = "linux")]
pub(crate) fn peak(dir: &Path) -> std::io::Result<u64> {
    std::fs::read_to_string(dir.join("memory.peak"))?
        .trim()
        .parse::<u64>()
        .map_err(std::io::Error::other)
}

/// Whether the cgroup at `dir` reads `memory.swap.max` 0. A file that cannot be read is no.
#[cfg(target_os = "linux")]
pub(crate) fn swap_off(dir: &Path) -> bool {
    fastgate_base::bounded_io::text(&dir.join("memory.swap.max")).is_ok_and(|v| v.trim() == "0")
}

/// The shared memory the cgroup at `dir` holds, from its `memory.stat`, when it can be read.
#[cfg(target_os = "linux")]
pub(crate) fn shmem(dir: &Path) -> Option<u64> {
    let stat = fastgate_base::bounded_io::text(&dir.join("memory.stat")).ok()?;
    fastgate_base::kernel_files::keyed(&stat, "shmem")
}

/// What the programs in the cgroup at `dir` hold now, from its `memory.stat`: memory the machine
/// counts as taken. It counts their file cache as free, because the kernel drops that on demand.
pub(crate) fn taken(dir: &Path) -> Option<u64> {
    let stat = fastgate_base::bounded_io::text(&dir.join("memory.stat")).ok()?;
    let of = |field| kernel_files::keyed(&stat, field);
    Some(of("anon")?.saturating_add(of("shmem")?))
}

/// The charge and its breakdown. The kernel can update the totals before the counters.
pub(crate) fn current_and_stats(dir: &Path) -> Option<(u64, String)> {
    let text = fastgate_base::bounded_io::text(&dir.join("memory.current")).ok()?;
    let current = kernel_files::count(&text)?;
    let stats = fastgate_base::bounded_io::text(&dir.join("memory.stat")).ok()?;
    Some((current, stats))
}

/// The part of a live grant that the ancestor still counts. Deduct even potentially
/// reclaimable cache here, so the same pages never also pay down a promise.
pub(crate) fn held(dir: &Path) -> Option<u64> {
    let (current, stats) = current_and_stats(dir)?;
    let inactive = kernel_files::clean_inactive(&stats, current)?;
    Some(current.saturating_sub(inactive))
}

/// The full-stall line of the cgroup at `dir`'s memory pressure; `None` when it has no such file.
pub(crate) fn memory_pressure(dir: &Path) -> fastgate_diag::Result<Option<f64>> {
    super::pressure(&dir.join("memory.pressure"), "full")
}

/// How often the cgroup at `dir` met a memory limit of its own: the line above which the kernel
/// slows its programs, or its cap. The limits of the cgroups above and below it are not counted.
pub(crate) fn own_limit_met(dir: &Path) -> Option<u64> {
    let events = fastgate_base::bounded_io::text(&dir.join("memory.events.local")).ok()?;
    let of = |event| kernel_files::keyed(&events, event);
    Some(of("high")?.saturating_add(of("max")?))
}

/// The cgroup folder this process runs in.
pub fn own() -> fastgate_diag::Result<PathBuf> {
    crate::machine::units::systemd::cgroup::own().map_err(unread)
}

/// The cgroup folder this process runs in, or `None` on a host with no cgroup tree, where no
/// cgroup holds this process, so none bounds its runs or funds a child allocation.
pub(crate) fn own_in_tree() -> fastgate_diag::Result<Option<PathBuf>> {
    if HOST_HAS_TREE {
        own().map(Some)
    } else {
        Ok(None)
    }
}

/// Whether this host keeps processes in a cgroup tree.
const HOST_HAS_TREE: bool = cfg!(target_os = "linux");

/// A cgroup file's read failure, which names the file, as this module's diagnostic.
fn unread(cause: String) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::MACHINE_UNREADABLE, cause)
        .boxed()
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
pub fn bounds() -> fastgate_diag::Result<Vec<PathBuf>> {
    Ok(ancestors(&own()?))
}

/// The first memory or CPU limit that a move from `own` into `slice` would leave behind.
/// A memory limit still applies if a common ancestor enforces the same or a smaller limit.
pub fn limit_outside(own: &Path, slice: &Path) -> fastgate_diag::Result<Option<PathBuf>> {
    lost_limit(ancestors(own), slice)
}

fn lost_limit(ancestors: Vec<PathBuf>, slice: &Path) -> fastgate_diag::Result<Option<PathBuf>> {
    let (kept, left): (Vec<_>, Vec<_>) = ancestors
        .into_iter()
        .partition(|dir| slice.starts_with(dir));
    let mut kept_max = u64::MAX;
    for dir in kept {
        if let Some(limit) = memory(&dir)? {
            kept_max = kept_max.min(limit.max);
        }
    }
    for dir in left {
        if memory(&dir)?.is_some_and(|limit| limit.max < kept_max) || cpu_quota(&dir)?.is_some() {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// A file's text, or `None` when it is not there.
fn read_opt(file: &Path) -> fastgate_diag::Result<Option<String>> {
    match fastgate_base::bounded_io::text(file) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(file, &e.to_string())),
    }
}

#[cfg(test)]
mod tree_tests {
    /// A host with a cgroup tree places this process in it; one without has no place to name.
    #[test]
    fn own_in_tree_names_a_cgroup_only_where_the_host_has_a_tree() {
        let own = super::own_in_tree().expect("readable");
        assert_eq!(own.is_some(), super::HOST_HAS_TREE, "{own:?}");
    }
}

// Each test reads cgroup files, which only a Linux host has.
#[cfg(all(test, target_os = "linux"))]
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
    fn slice_cache_respects_descendant_protection_and_keeps_the_kernel_limit() {
        const MIB: u64 = 1 << 20;
        let g = group(&[
            ("memory.max", "1048576000"),
            ("memory.current", "943718400"),
            ("memory.min", "0"),
            ("memory.low", "0"),
            (
                "memory.stat",
                "anon 314572800\nfile 629145600\nshmem 104857600\nactive_file 0\nfile_mapped 41943040\nunevictable 10485760\ninactive_file 524288000\nfile_dirty 20971520\nfile_writeback 31457280\n",
            ),
        ]);
        let m = memory(g.path()).unwrap().unwrap();
        assert_eq!(
            (m.max, m.used, m.room()),
            (1000 * MIB, 500 * MIB, 500 * MIB)
        );
        assert_eq!(cache_estimate(g.path()), Some(400 * MIB));
        let descendant = g.path().join("protected");
        std::fs::create_dir(&descendant).unwrap();
        std::fs::write(descendant.join("memory.min"), "104857600").unwrap();
        assert_eq!(
            cache_estimate(g.path()),
            Some(0),
            "partial protection cannot earn an estimate"
        );
        std::fs::write(descendant.join("memory.low"), "0").unwrap();
        assert_eq!(cache_estimate(g.path()), Some(300 * MIB));
        assert_eq!(memory(g.path()).unwrap().unwrap().room(), 400 * MIB);
        let free = group(&[("memory.max", "max")]);
        assert_eq!(memory(free.path()).unwrap(), None);
        assert_eq!(memory(&g.path().join("gone")).unwrap(), None);
    }

    #[test]
    fn slice_cache_counts_only_clean_inactive_file_pages() {
        let g = group(&[
            ("memory.max", "4096"),
            ("memory.current", "4000"),
            ("memory.low", "0"),
            ("memory.min", "0"),
        ]);
        let room = |inactive, extra: &str| {
            let stats = format!(
                "anon 1000\nfile 2900\nshmem 200\nfile_mapped 0\nunevictable 0\n\
                 active_file 1700\ninactive_file {inactive}\n{extra}"
            );
            std::fs::write(g.path().join("memory.stat"), stats).unwrap();
            memory(g.path()).unwrap().unwrap().room()
        };
        let clean = "file_dirty 0\nfile_writeback 0\n";
        assert_eq!(room(1000, clean), 1096);
        assert_eq!(room(1000, "file_dirty 100\nfile_writeback 300\n"), 696);
        assert_eq!(room(0, clean), 96);
        assert_eq!(room(1000, "file_dirty 50\n"), 96);
        assert_eq!(room(1000, "file_dirty 0\nfile_writeback ?\n"), 96);
        assert_eq!(room(1000, "file_dirty 1000\nfile_writeback 10\n"), 96);
        assert_eq!(room(u64::MAX, clean), 96);
    }

    #[test]
    fn slice_cache_cannot_replace_mapped_inactive_files_with_active_ones() {
        let g = group(&[
            ("memory.max", "4000"),
            ("memory.current", "3000"),
            ("memory.min", "0"),
            ("memory.low", "0"),
            (
                "memory.stat",
                "anon 0\nfile 3000\nshmem 0\nfile_mapped 1000\nunevictable 0\n\
                 active_file 2000\ninactive_file 1000\nfile_dirty 0\nfile_writeback 0\n",
            ),
        ]);
        assert_eq!(memory(g.path()).unwrap().unwrap().room(), 1000);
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
        let m = memory(no_stat.path()).expect("reads").expect("a limit");
        assert_eq!(m.room(), 100, "unknown cache fields earn no credit");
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
        let partial = group(&[
            ("memory.max", "1000\n"),
            ("memory.current", "9\n"),
            ("memory.stat", "inactive_file 8\n"),
        ]);
        let m = memory(partial.path()).expect("reads").expect("a limit");
        assert_eq!(m.used, 9, "partial cache statistics earn no credit");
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
    fn a_child_scope_can_leave_a_redundant_limit_but_cannot_escape_a_tighter_one() {
        let parent = group(&[
            ("memory.max", "1000"),
            ("memory.current", "1"),
            ("memory.stat", "inactive_file 0"),
        ]);
        let caller = parent.path().join("caller.scope");
        std::fs::create_dir(&caller).unwrap();
        for (field, value) in [
            ("memory.max", "1000"),
            ("memory.current", "1"),
            ("memory.stat", "inactive_file 0"),
        ] {
            std::fs::write(caller.join(field), value).unwrap();
        }
        let destination = parent.path().join("child.slice");
        let paths = vec![caller.clone(), parent.path().to_owned()];
        assert_eq!(lost_limit(paths.clone(), &destination).unwrap(), None);
        std::fs::write(caller.join("memory.max"), "700").unwrap();
        assert_eq!(
            lost_limit(paths.clone(), &destination).unwrap(),
            Some(caller.clone())
        );
        std::fs::write(caller.join("memory.max"), "1000").unwrap();
        std::fs::write(caller.join("cpu.max"), "20000 100000").unwrap();
        assert_eq!(lost_limit(paths, &destination).unwrap(), Some(caller));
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
