//! Read-only inventory of the known sources of disk usage.

use crate::frame::spec::Failure;
use fast_gate_config::amount::Amount;
use fast_gate_git::Repo;
use fast_gate_home::Area;
use fast_gate_queue::disk::Space;
use fast_gate_queue::{Limits, Store, bytes};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize)]
pub(super) struct Report {
    filesystems: Vec<Space>,
    holders: Vec<Holder>,
    unknown: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Holder {
    kind: &'static str,
    path: PathBuf,
    allocated_bytes: u64,
}

impl Report {
    pub(super) fn observe() -> Result<Self, Failure> {
        let home = fast_gate_home::locate()?.path;
        let global = fast_gate_config::load_global(&home).map_err(Failure)?;
        let floor = Limits::from_config(&global.global.reserve)?.disk_floor;
        let store = Store::existing(&Area::Queue.path(&home))?;
        let mut report = Self::default();
        report.probe(&home, floor);
        if let Some(queue) = &store {
            report.probe(queue.root(), floor);
        }
        report.hold("fast-gate home (includes results cache)", home.clone());
        report.hold("results cache", Area::Cache.path(&home));

        let mut roots = BTreeSet::new();
        if let Ok(cwd) = std::env::current_dir() {
            report.probe(&cwd, floor);
            if let Ok(repo) = Repo::open(&cwd) {
                roots.insert(repo.top);
            }
        }
        if let Some(queue) = store {
            match queue.scan() {
                Ok(scan) => {
                    roots.extend(
                        scan.leases
                            .into_iter()
                            .map(|live| live.lease.ticket.who.worktree),
                    );
                    roots.extend(scan.tickets.into_iter().map(|ticket| ticket.who.worktree));
                }
                Err(error) => report.unknown.push(error.cause),
            }
        }
        for root in worktrees(roots) {
            if !root
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir())
            {
                continue;
            }
            report.probe(&root, floor);
            for target in build_folders(&root) {
                report.probe(&target, floor);
                report.hold("checkout build", target);
            }
        }
        report
            .holders
            .sort_by_key(|entry| std::cmp::Reverse(entry.allocated_bytes));
        Ok(report)
    }

    fn probe(&mut self, path: &Path, floor: Amount) {
        match Space::read(path, floor) {
            Ok(Some(space))
                if !self
                    .filesystems
                    .iter()
                    .any(|known| known.filesystem_device == space.filesystem_device) =>
            {
                self.filesystems.push(space);
            }
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(error) => self.unknown.push(format!("{}: {error}", path.display())),
        }
    }

    fn hold(&mut self, kind: &'static str, path: PathBuf) {
        match fs::symlink_metadata(&path) {
            Ok(meta) => match allocated(&path, &meta) {
                Ok(allocated_bytes) => self.holders.push(Holder {
                    kind,
                    path,
                    allocated_bytes,
                }),
                Err(error) => self.unknown.push(format!("{}: {error}", path.display())),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => self.unknown.push(format!("{}: {error}", path.display())),
        }
    }

    pub(super) fn text(&self) -> String {
        let mut text = String::from("Disk space for known output locations\n");
        for space in &self.filesystems {
            let _ = writeln!(
                text,
                "  {} free of {} · floor {} · {}",
                bytes(space.available),
                bytes(space.total),
                bytes(space.floor),
                space.path.display()
            );
        }
        for entry in &self.holders {
            let _ = writeln!(
                text,
                "  {} · {} · {}",
                bytes(entry.allocated_bytes),
                entry.kind,
                entry.path.display()
            );
        }
        for note in &self.unknown {
            let _ = writeln!(text, "  unknown · {note}");
        }
        text
    }
}

fn worktrees(roots: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let mut visited = BTreeSet::new();
    let mut result = BTreeSet::new();
    for root in roots {
        if let Ok(repo) = Repo::open(&root)
            && let Ok(common) = repo.common_dir()
        {
            if visited.insert(common) {
                result.extend(repo.worktrees().unwrap_or_else(|_| vec![root]));
            }
        } else {
            result.insert(root);
        }
    }
    result
}

fn build_folders(root: &Path) -> Vec<PathBuf> {
    let mut paths = vec![root.join("target"), root.join("tools/parity/target")];
    if let Ok(apps) = fs::read_dir(root.join("apps")) {
        paths.extend(
            apps.flatten()
                .filter(|app| app.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|app| app.path().join("target")),
        );
    }
    paths.retain(|path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir()));
    paths
}

fn allocated(root: &Path, root_meta: &Metadata) -> io::Result<u64> {
    let mut bytes = 0u64;
    let mut pending = vec![(root.to_path_buf(), root_meta.clone())];
    let mut seen = BTreeSet::new();
    while let Some((path, meta)) = pending.pop() {
        if meta.dev() != root_meta.dev() || !seen.insert(meta.ino()) {
            continue;
        }
        bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                match entry.path().symlink_metadata() {
                    Ok(meta) => pending.push((entry.path(), meta)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inventory_counts_hard_links_once_and_never_walks_symlinks() {
        let temp = tempfile::tempdir().expect("fixture");
        let root = temp.path().join("target");
        fs::create_dir(&root).expect("target directory");
        let artifact = root.join("artifact");
        fs::write(&artifact, [1; 8192]).expect("allocate artifact");
        fs::hard_link(&artifact, root.join("same-artifact")).expect("hard link");
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("another directory");
        fs::write(elsewhere.join("other"), [1; 16384]).expect("allocate unrelated output");
        let link = root.join("outside");
        std::os::unix::fs::symlink(elsewhere, &link).expect("external link");
        let metadata = root.symlink_metadata().expect("directory allocation");
        let file_blocks = artifact
            .symlink_metadata()
            .expect("artifact allocation")
            .blocks();
        let link_blocks = link.symlink_metadata().expect("link allocation").blocks();
        assert_eq!(
            allocated(&root, &metadata).expect("inventory"),
            (metadata.blocks() + file_blocks + link_blocks) * 512
        );
    }
}
