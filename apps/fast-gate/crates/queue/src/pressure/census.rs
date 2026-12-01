//! Report a disjoint set of outside workloads. Service/scope totals can include their own
//! subgroups, but never an identified fast-gate cgroup.

use super::OutsideMemory;
use fast_gate_home::regular;
use fast_gate_process::process::scope::name::is_component;
use std::fs;
use std::path::Path;
use std::time::Instant;

const VISITS: usize = 4_096;
const DEPTH: u8 = 32;
const TOP: usize = 8;
const MAX_PATH: usize = 1024;

pub(super) fn read(end: Instant) -> (Vec<OutsideMemory>, bool) {
    let root = Path::new(crate::machine::CGROUP_ROOT);
    let memory = regular::read(&root.join("cgroup.controllers"), 1024)
        .ok()
        .flatten()
        .is_some_and(|raw| {
            raw.split(|byte| byte.is_ascii_whitespace())
                .any(|word| word == b"memory")
        });
    if memory {
        read_at(root, end)
    } else {
        (Vec::new(), false)
    }
}

fn read_at(root: &Path, end: Instant) -> (Vec<OutsideMemory>, bool) {
    let mut scan = Census {
        root,
        end,
        remaining: VISITS,
        complete: true,
    };
    let branch = scan.walk(root, 0);
    (branch.largest, scan.complete)
}

struct Census<'a> {
    root: &'a Path,
    end: Instant,
    remaining: usize,
    complete: bool,
}

#[derive(Default)]
struct Branch {
    largest: Vec<OutsideMemory>,
    /// An ancestor must not publish an inclusive total if some of its subtree is unverified.
    excluded: bool,
}

impl Branch {
    fn insert(&mut self, entry: OutsideMemory) {
        let position = self.largest.partition_point(|prior| {
            prior.memory_current > entry.memory_current
                || (prior.memory_current == entry.memory_current && prior.cgroup < entry.cgroup)
        });
        if position < TOP {
            self.largest.insert(position, entry);
            self.largest.truncate(TOP);
        }
    }

    fn merge(&mut self, branch: Self) {
        self.excluded |= branch.excluded;
        for entry in branch.largest {
            self.insert(entry);
        }
    }
}

impl Census<'_> {
    fn walk(&mut self, dir: &Path, depth: u8) -> Branch {
        if owned(dir) {
            return Branch {
                excluded: true,
                ..Branch::default()
            };
        }
        if depth > DEPTH || !self.visit() {
            return self.missing();
        }
        let current = if depth == 0 {
            Ok(None)
        } else {
            memory_current(dir)
        };
        if matches!(current, Ok(Some(0))) {
            return Branch::default();
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return self.missing();
        };
        let mut branch = Branch::default();
        let mut has_child = false;
        for entry in entries {
            if Instant::now() >= self.end {
                branch.merge(self.missing());
                break;
            }
            match entry.and_then(|entry| Ok((entry.file_type()?, entry.path()))) {
                Ok((kind, child)) if kind.is_dir() => {
                    has_child = true;
                    branch.merge(self.walk(&child, depth + 1));
                }
                Ok(_) => {}
                Err(_) => branch.merge(self.missing()),
            }
        }
        if depth > 0 && !branch.excluded && (!has_child || unit(dir)) {
            return self.workload(dir, current);
        }
        branch
    }

    fn visit(&mut self) -> bool {
        if Instant::now() >= self.end || self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }

    fn missing(&mut self) -> Branch {
        self.complete = false;
        Branch {
            excluded: true,
            ..Branch::default()
        }
    }

    fn workload(&mut self, dir: &Path, current: std::io::Result<Option<u64>>) -> Branch {
        let Some(cgroup) = dir.strip_prefix(self.root).ok().and_then(Path::to_str) else {
            return self.missing();
        };
        if cgroup.len() >= MAX_PATH {
            return self.missing();
        }
        match current {
            Ok(Some(bytes)) => {
                let entry = OutsideMemory {
                    cgroup: format!("/{cgroup}"),
                    memory_current: bytes,
                };
                Branch {
                    largest: vec![entry],
                    excluded: false,
                }
            }
            // The memory controller can be absent in a delegated subgroup. Its enclosing
            // workload may still supply the aggregate from its own controller.
            Ok(None) => Branch::default(),
            Err(_) => self.missing(),
        }
    }
}

fn memory_current(dir: &Path) -> std::io::Result<Option<u64>> {
    let raw = regular::read(&dir.join("memory.current"), 128).map_err(super::files::read_error)?;
    raw.map(|raw| {
        std::str::from_utf8(&raw)
            .ok()
            .and_then(crate::machine::parse::count)
            .ok_or_else(|| std::io::Error::other("invalid memory.current"))
    })
    .transpose()
}

fn unit(dir: &Path) -> bool {
    matches!(
        dir.extension().and_then(|extension| extension.to_str()),
        Some("scope" | "service")
    )
}

pub(super) fn owned(dir: &Path) -> bool {
    let Some(component) = dir
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit('-').next())
    else {
        return false;
    };
    match dir.extension().and_then(|extension| extension.to_str()) {
        Some("slice") => {
            crate::scope::Slice::from_dir(dir).is_some()
                || ['r', 't']
                    .into_iter()
                    .any(|kind| is_component(component, kind))
        }
        Some("scope") => ['l', 'w']
            .into_iter()
            .any(|kind| is_component(component, kind)),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
