//! Read-only inventory of the known sources of disk usage.

use crate::frame::spec::Failure;
use fastgate_queue::disk::Space;
use fastgate_queue::{Limits, Store, bytes};
use fastgate_status::builds::{allocated, build_folders, worktrees};
use fastgate_store::Area;
use fastgate_workspace::config::amount::Amount;
use fastgate_workspace::git::Repo;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::io;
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
        let home = fastgate_store::locate()?.path;
        let global = fastgate_workspace::config::load_global(&home).map_err(Failure)?;
        let floor = Limits::from_config(&global.global.reserve)?.disk_floor;
        let store = Store::existing(&Area::Queue.path(&home))?;
        let mut report = Self::default();
        report.probe(&home, floor);
        if let Some(queue) = &store {
            report.probe(queue.root(), floor);
        }
        report.hold("fastgate home (includes results cache)", home.clone());
        report.hold("results cache", Area::Cache.path(&home));

        let mut roots = BTreeSet::new();
        if let Ok(cwd) = std::env::current_dir() {
            report.probe(&cwd, floor);
            if let Ok(repo) = Repo::open(&cwd) {
                roots.insert(repo.top);
            }
        }
        if let Some(queue) = store {
            #[cfg(target_os = "linux")]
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
            #[cfg(not(target_os = "linux"))]
            match queue.checkout_roots() {
                Ok(checkouts) => roots.extend(checkouts),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filesystem_json_contains_only_documented_fields() {
        let report = Report {
            filesystems: vec![Space {
                path: PathBuf::from("checkout"),
                filesystem_device: 1,
                total: 100,
                user_capacity_ceiling: 90,
                available: 30,
                floor: 20,
            }],
            ..Report::default()
        };
        let document = serde_json::to_value(report).expect("doctor disk report serializes");
        assert_eq!(
            document["filesystems"],
            json!([{"path": "checkout", "filesystem_device": 1, "total": 100,
                    "available": 30, "floor": 20}])
        );
    }
}
