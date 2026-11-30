//! Read-only process membership of a cgroup tree.

use std::collections::BTreeSet;
use std::path::Path;

/// The process IDs in the cgroup at `dir` and every cgroup below it. A cgroup that is gone holds
/// none.
pub fn members(dir: &Path) -> Result<BTreeSet<u32>, String> {
    let owned = dir.to_owned();
    crate::bounded_io::with_deadline(move || members_now(&owned).map_err(std::io::Error::other))
        .map_err(|e| format!("{} could not be scanned: {e}", dir.display()))
}

fn members_now(dir: &Path) -> Result<BTreeSet<u32>, String> {
    let mut out = BTreeSet::new();
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("{} cannot be read: {e}", dir.display())),
        Ok(_) => {}
    }
    walk(dir, &mut out)?;
    Ok(out)
}

fn walk(dir: &Path, out: &mut BTreeSet<u32>) -> Result<(), String> {
    let procs = dir.join("cgroup.procs");
    match crate::bounded_io::text_now(&procs) {
        Ok(text) => {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let pid = line
                    .parse()
                    .map_err(|_| format!("{} holds `{line}`", procs.display()))?;
                out.insert(pid);
            }
        }
        // A child cgroup removed while the tree was walked held nothing.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.exists() => return Ok(()),
        Err(e) => return Err(format!("{} cannot be read: {e}", procs.display())),
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{} cannot be listed: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("{} cannot be listed: {e}", dir.display()))?;
        let is_dir = entry
            .file_type()
            .map_err(|e| format!("{} cannot be read: {e}", entry.path().display()))?
            .is_dir();
        if is_dir {
            walk(&entry.path(), out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_that_is_gone_holds_nothing_and_one_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(members(&dir.path().join("gone")), Ok(BTreeSet::new()));
        let fake = dir.path().join("cg");
        std::fs::create_dir_all(fake.join("child")).expect("folders");
        std::fs::write(fake.join("cgroup.procs"), "1\n").expect("write");
        assert!(members(&fake).is_err(), "a child with no cgroup.procs");
        std::fs::write(fake.join("child/cgroup.procs"), "2\nx\n").expect("write");
        assert!(members(&fake).is_err(), "a line that is no process ID");
        std::fs::write(fake.join("child/cgroup.procs"), "2\n3\n").expect("write");
        assert_eq!(members(&fake), Ok(BTreeSet::from([1, 2, 3])));
    }
}
