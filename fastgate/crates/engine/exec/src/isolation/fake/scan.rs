//! Finding a fake unit's processes, the way a kernel that tracks a tree would. Every process a
//! fake unit starts is in the unit's ledger and carries the unit's path in a variable, and so does
//! everything it starts until something clears its environment. A process is a member when its
//! variable names the unit, when the ledger names it by its ID and start, or when it descends
//! from such a process; each member found is added to the ledger, so it stays found after its
//! environment is cleared, its environment cannot be read, or its parent exits.
//!
//! One process can still be missed: one whose environment was cleared or unreadable and whose
//! parent exited before any census of its unit saw it, because nothing then links it to the unit.
//! A kernel's own tracking cannot miss it; the real backends' contract tests start such a process.

use super::state;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// The variable that names the units a process belongs to: each unit's number, outermost first,
/// as `/<lease>/<target>`.
pub const TAG: &str = "FG_TEST_ISOLATION_UNIT";

/// One live process of a fake unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub started: u64,
    pub group: i32,
    pub session: i32,
}

/// One live process as `/proc` shows it.
#[derive(Debug, Clone)]
struct Task {
    parent: u32,
    member: Member,
    tag: Option<String>,
}

/// The live processes, zombies left out, of unit `id`. Each one found by ancestry alone is added
/// to the unit's ledger.
pub fn members(id: u64) -> Result<BTreeMap<u32, Member>, String> {
    let tasks = tasks()?;
    let ledger = state::ledger(id).map_err(|e| format!("the unit's ledger: {e}"))?;
    let seed = |pid: u32, task: &Task| {
        task.tag.as_deref().is_some_and(|tag| names(tag, id))
            || ledger.contains(&(pid, task.member.started))
    };
    let mut out = BTreeMap::new();
    let mut found = Vec::new();
    for (&pid, task) in &tasks {
        if seed(pid, task) || descends_from_seed(pid, &tasks, &seed) {
            out.insert(pid, task.member);
            if !ledger.contains(&(pid, task.member.started)) {
                found.push((pid, task.member.started));
            }
        }
    }
    state::record_up(id, &found).map_err(|e| format!("the unit's ledger: {e}"))?;
    Ok(out)
}

/// Process `pid` as a member of unit `id`, or `None` when it is gone, a zombie or no member.
pub fn member(pid: u32, id: u64) -> Result<Option<Member>, String> {
    Ok(members(id)?.remove(&pid))
}

/// Whether an ancestor of `pid`, read through each ancestor's start so a reused ID is never taken
/// for an ancestor, passes `seed`.
fn descends_from_seed(
    pid: u32,
    tasks: &BTreeMap<u32, Task>,
    seed: &dyn Fn(u32, &Task) -> bool,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut child = &tasks[&pid];
    while seen.insert(child.parent) {
        let Some(parent) = tasks.get(&child.parent) else {
            return false;
        };
        if parent.member.started > child.member.started {
            return false;
        }
        if seed(child.parent, parent) {
            return true;
        }
        child = parent;
    }
    false
}

/// Whether a tag such as `/3/7` names unit `id`, itself or one it nests in.
pub fn names(tag: &str, id: u64) -> bool {
    chain(tag).contains(&id)
}

/// The units a tag names, outermost first.
pub fn chain(tag: &str) -> Vec<u64> {
    tag.split('/')
        .skip(1)
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Every live process, zombies left out, with its tag where its environment can be read.
fn tasks() -> Result<BTreeMap<u32, Task>, String> {
    let mut out = BTreeMap::new();
    let entries = std::fs::read_dir("/proc").map_err(|e| format!("/proc: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("/proc: {e}"))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(task) = task(pid)? {
            out.insert(pid, task);
        }
    }
    Ok(out)
}

fn task(pid: u32) -> Result<Option<Task>, String> {
    let Some(stat) = read(pid, "stat")? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&stat);
    let fields = fastgate_base::proc::Stat::parse(&text)
        .ok_or_else(|| format!("/proc/{pid}/stat is malformed"))?;
    if matches!(fields.state(), Some("Z" | "X")) {
        return Ok(None);
    }
    let parsed = (|| {
        Some((
            fields.parent()?,
            Member {
                started: fields.start_time()?,
                group: fields.group()?,
                session: fields.session()?,
            },
        ))
    })();
    let (parent, member) = parsed.ok_or_else(|| format!("/proc/{pid}/stat is malformed"))?;
    let tag = read(pid, "environ")?.and_then(|environ| tag_of(&environ));
    Ok(Some(Task {
        parent,
        member,
        tag,
    }))
}

fn tag_of(environ: &[u8]) -> Option<String> {
    let prefix = format!("{TAG}=");
    environ
        .split(|b| *b == 0)
        .find_map(|entry| entry.strip_prefix(prefix.as_bytes()))
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

/// A file under `/proc/<pid>`, or `None` when the process is gone or the file is closed to this
/// user, as another user's environment is.
fn read(pid: u32, file: &str) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(format!("/proc/{pid}/{file}")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e)
            if fastgate_base::proc::vanished(&e) || e.kind() == io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(e) => Err(format!("/proc/{pid}/{file}: {e}")),
    }
}
