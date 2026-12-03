//! Consume the gate coordinator's private plan without widening unproved allocations.

use crate::{contract::RunCtx, folder::Folder};
use fastgate_queue::machine::cgroup;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
mod scope;
use scope::Scope;

pub(crate) const ENV: &str = "FG_CTL_RUST_WIDTH_PLAN";
pub(super) const PROBE: &str = "__ctl-suite-capacity";
const VERSION: &str = "2";
const MIB: u64 = 1 << 20;
const MAX_LANES: usize = 4;
const PLAN_BYTES: usize = 16 * 1024;

pub(super) fn capability(args: impl Iterator<Item = OsString>) -> std::process::ExitCode {
    if args.count() != 0 {
        return std::process::ExitCode::from(2);
    }
    println!("{VERSION}");
    std::process::ExitCode::SUCCESS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    total: Resources,
    case: u64,
    peers: Vec<Peer>,
    scope: Scope,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resources {
    threads: u32,
    memory: u64,
}

impl Resources {
    fn parse(threads: Option<&str>, memory: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            threads: positive(threads)?,
            memory: positive(memory)?,
        })
    }

    fn remove(self, peer: Self) -> Option<Self> {
        Some(Self {
            threads: self.threads.checked_sub(peer.threads)?,
            memory: self.memory.checked_sub(peer.memory)?,
        })
    }

    fn width(self, case: u64) -> Option<u32> {
        let room = self.memory.checked_div(case)?.min(u64::from(self.threads));
        (room > 0).then_some(room as u32)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    reserved: Resources,
    marker: PathBuf,
    directory: Option<(u64, u64)>,
    slices: Vec<PathBuf>,
}

impl Peer {
    fn parse(line: &str, logs: &Path, scope: &Scope) -> Result<Self, String> {
        let mut fields = line.split('\t');
        let reserved = Resources::parse(fields.next(), fields.next())?;
        let marker = PathBuf::from(fields.next().ok_or("the gate worker marker is missing")?);
        let parent = marker_parent(&marker, logs)?;
        let slices: Vec<_> = fields.map(PathBuf::from).collect();
        if slices != expected_slices(&marker, scope)? {
            return Err("the gate worker plan needs its expected child slices".into());
        }
        let directory = Folder::open_private(parent).ok().map(|dir| dir.identity());
        Ok(Self {
            reserved,
            marker,
            directory,
            slices,
        })
    }

    fn marked(&self) -> bool {
        let read = || {
            let dir = Folder::reopen_claim(self.marker.parent()?, self.directory?).ok()?;
            dir.read_bounded(name(&self.marker).ok()?, b"retired\n".len())
                .ok()?
        };
        read().is_some_and(|bytes| bytes == b"retired\n")
    }
}

impl Plan {
    pub(super) fn from_env(ctx: &RunCtx<'_>, limit: u32) -> Result<Option<Self>, String> {
        let Some(path) = std::env::var_os(ENV).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let path = Path::new(&path);
        let logs = ctx.root.join("logs");
        let parent = marker_parent(path, &logs)?;
        let dir = Folder::open_private(parent)?;
        let data = dir
            .read_bounded(name(path)?, PLAN_BYTES)?
            .ok_or("the gate worker plan is missing")?;
        let text = std::str::from_utf8(&data).map_err(|_| "the gate worker plan is not text")?;
        let plan = Self::parse(text, &logs, Scope::enclosing()?)?;
        let memory = plan.total.memory.checked_mul(MIB);
        if !ctx.launcher.scoped()
            || memory.is_none_or(|memory| !fits_hard_limit(memory).unwrap_or(false))
        {
            return Err("the gate worker plan does not fit a verified memory limit".into());
        }
        plan.limits(limit)?;
        Ok(Some(plan))
    }

    fn parse(text: &str, logs: &Path, scope: Scope) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some(VERSION) {
            return Err("the gate worker plan has an unknown version".into());
        }
        let mut header = lines.next().unwrap_or_default().split_whitespace();
        let total = Resources::parse(header.next(), header.next())?;
        let case = positive(header.next())?;
        let count: usize = match header.next() {
            Some("0") => 0,
            other => positive(other)?,
        };
        if count > MAX_LANES || header.next().is_some() || !text.ends_with('\n') {
            return Err("the gate worker plan has an invalid header".into());
        }
        let mut peers = Vec::new();
        let mut markers = std::collections::BTreeSet::new();
        let mut slices = std::collections::BTreeSet::new();
        for line in lines.take(count + 1) {
            let peer = Peer::parse(line, logs, &scope)?;
            if !markers.insert(peer.marker.clone())
                || !peer.slices.iter().all(|path| slices.insert(path.clone()))
            {
                return Err("the gate worker plan repeats a peer".into());
            }
            peers.push(peer);
        }
        if peers.len() != count {
            return Err("the gate worker plan's peer count does not match its rows".into());
        }
        Ok(Self {
            total,
            case,
            peers,
            scope,
        })
    }

    pub(super) fn limits(&self, limit: u32) -> Result<(u32, u32), String> {
        let maximum = self
            .total
            .width(self.case)
            .filter(|&n| n <= limit)
            .ok_or("the gate worker plan exceeds the target's thread grant")?;
        let initial = self
            .available(|_| false)
            .ok_or("the gate worker plan cannot fund even one Rust case")?;
        Ok((initial, maximum))
    }

    pub(super) fn capacity(&self) -> Option<u32> {
        self.available(|peer| peer.marked() && self.scope.empty(&peer.slices))
    }

    fn available(&self, retired: impl Fn(&Peer) -> bool) -> Option<u32> {
        self.peers
            .iter()
            .filter(|peer| !retired(peer))
            .try_fold(self.total, |left, peer| left.remove(peer.reserved))?
            .width(self.case)
    }
}

fn marker_parent<'a>(file: &'a Path, logs: &Path) -> Result<&'a Path, String> {
    let parent = file
        .parent()
        .ok_or("the gate worker plan needs a directory")?;
    let under_logs = parent
        .strip_prefix(logs)
        .map_err(|_| "the gate worker plan is outside the logs folder")?;
    let mut components = under_logs.components();
    if !file.is_absolute()
        || !matches!(components.next(), Some(Component::Normal(dir)) if dir.to_str().is_some_and(|s| s.starts_with(".gate-batch.")))
        || components.next().is_some()
    {
        return Err("the gate worker plan needs a private batch directory".into());
    }
    Ok(parent)
}

fn expected_slices(marker: &Path, scope: &Scope) -> Result<Vec<PathBuf>, String> {
    let invalid = "the gate worker marker has an invalid batch or lane";
    let parent = marker.parent().ok_or(invalid)?;
    let batch = name(parent)?.strip_prefix(".gate-batch.").ok_or(invalid)?;
    if batch.len() != 8 || !batch.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid.into());
    }
    let lanes: &[&str] = match name(marker)? {
        "static.retired" => &["lint", "typecheck"],
        "check.retired" => &["check"],
        "parity.retired" => &["parity"],
        "gate-queue.retired" => &["gatequeue"],
        _ => return Err(invalid.into()),
    };
    lanes
        .iter()
        .map(|lane| scope.expected(batch, lane))
        .collect()
}

fn name(file: &Path) -> Result<&str, String> {
    file.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "the gate worker plan needs a UTF-8 file name".into())
}

fn positive<T: std::str::FromStr>(text: Option<&str>) -> Result<T, String> {
    let text = text.filter(|s| {
        s.as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'1'..=b'9'))
            && s.bytes().all(|b| b.is_ascii_digit())
    });
    text.and_then(|s| s.parse().ok())
        .ok_or_else(|| "the gate worker plan needs positive resource numbers".into())
}

fn fits_hard_limit(bytes: u64) -> fastgate_diag::Result<bool> {
    let mut bounded = false;
    for dir in cgroup::bounds()? {
        if let Some(memory) = cgroup::memory(&dir)? {
            bounded = true;
            if bytes > memory.max {
                return Ok(false);
            }
        }
    }
    Ok(bounded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reclaim_needs_both_threads_and_memory_and_retirement_of_the_exact_peer() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("checkout with spaces").join("logs");
        fs::create_dir_all(&logs).unwrap();
        let first = Folder::claim(&logs.join(".gate-batch.First123")).unwrap();
        let second = Folder::claim(&logs.join(".gate-batch.Peer1234")).unwrap();
        let enclosing = root.path().join("gate.slice");
        let plan = Plan::parse(
            &format!(
                "2\n16 12000 1500 2\n2\t5000\t{}/parity.retired\t{}\n1\t500\t{}/gate-queue.retired\t{}\n",
                first.path().display(),
                enclosing.join("gate-ladderFirst123parity.slice").display(),
                second.path().display(),
                enclosing.join("gate-ladderPeer1234gatequeue.slice").display(),
            ),
            &logs,
            Scope::fixture(enclosing),
        )
        .unwrap();
        assert_eq!(plan.limits(8).unwrap(), (4, 8));
        assert!(plan.limits(7).is_err());
        assert_eq!(plan.capacity(), Some(4));

        second.replace("gate-queue.retired", b"retired\n").unwrap();
        assert_eq!(
            plan.available(Peer::marked),
            Some(4),
            "the new thread has no memory"
        );
        first.replace("parity.retired", b"maybe\n").unwrap();
        assert_eq!(
            plan.capacity(),
            Some(4),
            "ambiguous evidence stays reserved"
        );
        first.replace("parity.retired", b"retired\n").unwrap();
        assert_eq!(plan.available(Peer::marked), Some(8));
        assert_eq!(
            plan.capacity(),
            Some(4),
            "text alone does not prove retirement"
        );
    }

    #[test]
    fn unproved_or_replaced_marker_directories_cannot_release_a_peer() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        fs::create_dir(&logs).unwrap();
        let path = logs.join(".gate-batch.Lane1234");
        let folder = Folder::claim(&path).unwrap();
        let enclosing = root.path().join("gate.slice");
        let text = format!(
            "2\n4 6000 1500 1\n2\t2000\t{}/check.retired\t{}\n",
            path.display(),
            enclosing.join("gate-ladderLane1234check.slice").display(),
        );
        let scope = Scope::fixture(enclosing);
        let plan = Plan::parse(&text, &logs, scope.clone()).unwrap();
        fs::rename(&path, logs.join(".gate-batch.retired")).unwrap();
        Folder::claim(&path)
            .unwrap()
            .replace("check.retired", b"retired\n")
            .unwrap();
        folder.read("check.retired").expect_err("replaced identity");
        assert_eq!(plan.available(Peer::marked), Some(2));
        assert!(
            Plan::parse(&text.replace("4 6000", "2 1000"), &logs, scope.clone())
                .unwrap()
                .limits(4)
                .is_err()
        );
        assert!(
            Plan::parse("2\n4 6000 1500 1\n", &logs, scope.clone()).is_err(),
            "truncating a complete peer row cannot free its reservation"
        );
        assert!(
            Plan::parse(
                &text.replace("Lane1234check", "Other123check"),
                &logs,
                scope
            )
            .is_err(),
            "another batch's slice cannot supply evidence"
        );
    }
}
