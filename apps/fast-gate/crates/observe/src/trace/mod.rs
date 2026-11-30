//! Bounded decoding of strace's merged PID stream. A missing or ambiguous line poisons the trace.

mod calls;
mod early;
mod fields;
mod writes;
pub use writes::WriteEvidence;

use crate::{InputKind, Presence, Unkeyable};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufRead},
    path::{Path, PathBuf},
};

const LINE_LIMIT: usize = 64 * 1024;
pub(crate) const TRACE_LIMIT: usize = 128 * 1024 * 1024;
const PATH_LIMIT: usize = 100_000;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Access {
    pub kind: InputKind,
    pub path: PathBuf,
    pub resolved: Option<PathBuf>,
    pub presence: Presence,
}

#[derive(Default)]
pub(crate) struct Parsed {
    pub accesses: BTreeSet<Access>,
    pub faults: BTreeSet<Unkeyable>,
    pub writes: Option<WriteEvidence>,
    primary: Option<u32>,
    live: BTreeSet<u32>,
    exited: BTreeSet<u32>,
    spawned: BTreeSet<u32>,
    pending: BTreeMap<u32, Pending>,
    early: early::Events,
    cwd: BTreeMap<u32, PathBuf>,
    shared_cwd: BTreeMap<u32, u32>,
    primary_exit: Option<Option<i32>>,
    scratch: Option<PathBuf>,
    generated: BTreeSet<PathBuf>,
    pipes: BTreeSet<u64>,
    boundary: Option<(PathBuf, PathBuf)>,
}

struct Pending {
    head: String,
    shared_cwd: bool,
}

impl Parsed {
    fn create(&mut self, path: &Path) -> bool {
        if !crate::forbidden(path)
            && path
                .components()
                .all(|part| !matches!(part, std::path::Component::ParentDir))
            && self
                .scratch
                .as_ref()
                .is_some_and(|root| path.starts_with(root) && root != path)
        {
            self.generated.insert(path.to_owned());
            return true;
        }
        false
    }

    fn access(&mut self, access: Access) {
        if access.kind == InputKind::Executable || !self.generated.contains(&access.path) {
            self.accesses.insert(access);
        }
    }

    pub fn matches_exit(&self, exit: Option<i32>) -> bool {
        self.primary_exit == Some(exit)
    }

    fn incomplete(&mut self) {
        self.faults.insert(Unkeyable::IncompleteTrace);
    }

    fn line(&mut self, line: &str, position: usize, root: &Path) -> Option<()> {
        let (pid, text) = line.split_once(' ')?;
        let pid: u32 = pid.parse().ok()?;
        let text = text.trim_start();
        if self.writes.is_some() && self.primary.is_some() && !self.known_pid(pid) {
            self.early.hold(pid, position, text);
            return Some(());
        }
        self.event(pid, text, root)?;
        while let Some((pid, text)) = self.early.next() {
            if self.event(pid, &text, root).is_none() {
                self.incomplete();
            }
        }
        Some(())
    }

    fn event(&mut self, pid: u32, text: &str, root: &Path) -> Option<()> {
        if self.exited.contains(&pid) {
            return None;
        }
        if text.starts_with("+++ ") {
            return self.exit(pid, text);
        }
        if text.starts_with("--- ") && text.ends_with(" ---") {
            return Some(());
        }
        if self.primary.is_none() {
            if !text.starts_with("execve(") {
                return None;
            }
            self.primary = Some(pid);
            self.cwd.insert(pid, root.to_owned());
        }
        self.live.insert(pid);
        self.call(pid, text)
    }

    fn exit(&mut self, pid: u32, text: &str) -> Option<()> {
        let text = text.strip_prefix("+++ ")?.strip_suffix(" +++")?;
        let status = if let Some(code) = text.strip_prefix("exited with ") {
            Some(code.parse().ok()?)
        } else if text.starts_with("killed by SIG") {
            None
        } else {
            return None;
        };
        self.live.remove(&pid);
        self.exited.insert(pid);
        self.cwd.remove(&pid);
        self.shared_cwd.remove(&pid);
        if self.pending.remove(&pid).is_some() {
            self.incomplete();
        }
        if self.primary == Some(pid) {
            self.primary_exit = Some(status);
        }
        Some(())
    }

    fn known_pid(&self, pid: u32) -> bool {
        self.primary == Some(pid) || self.spawned.contains(&pid)
    }

    fn shares_cwd(&self, pid: u32) -> bool {
        self.shared_cwd.get(&pid).is_some_and(|group| {
            self.shared_cwd
                .iter()
                .any(|(&member, owner)| member != pid && owner == group)
        })
    }

    fn change_write_cwd(&mut self, pid: u32, path: Option<PathBuf>, was_shared: bool) {
        if let Some(path) = path.filter(|_| !was_shared) {
            self.cwd.insert(pid, path);
        } else {
            self.cwd.remove(&pid);
        }
    }

    fn birth(&mut self, parent: u32, child: u32, shared: bool) -> Option<()> {
        if self.known_pid(child) {
            return None;
        }
        self.spawned.insert(child);
        if !self.exited.contains(&child) {
            self.live.insert(child);
        }
        if self.writes.is_some() && shared {
            let group = *self.shared_cwd.entry(parent).or_insert(parent);
            self.shared_cwd.insert(child, group);
            // A peer can change cwd between the kernel resolving a relative
            // name and strace printing it. Losing the last peer doesn't
            // establish a new base or repair the base copied by a fork.
            for (&member, _) in self.shared_cwd.iter().filter(|(_, owner)| **owner == group) {
                self.cwd.remove(&member);
            }
        } else if !self.exited.contains(&child)
            && let Some(path) = self.cwd.get(&parent).cloned()
        {
            self.cwd.entry(child).or_insert(path);
        }
        self.early.claim(child);
        Some(())
    }

    fn write_cwd(&self, pid: u32) -> Option<&Path> {
        self.cwd.get(&pid).map(PathBuf::as_path)
    }

    fn call(&mut self, pid: u32, text: &str) -> Option<()> {
        let mut shared_cwd = self.writes.is_some() && self.shares_cwd(pid);
        if let Some(head) = text.strip_suffix("<unfinished ...>") {
            let pending = Pending {
                head: head.to_owned(),
                shared_cwd,
            };
            if self.pending.insert(pid, pending).is_some() {
                return None;
            }
            return Some(());
        }
        let joined;
        let text = if let Some(resume) = text.strip_prefix("<... ") {
            let (name, tail) = resume.split_once(" resumed>")?;
            let head = self.pending.remove(&pid)?;
            if head.head.split_once('(')?.0 != name {
                return None;
            }
            shared_cwd |= head.shared_cwd;
            joined = head.head + tail;
            &joined
        } else {
            text
        };
        let (call, result) = text.rsplit_once(" = ")?;
        let (name, args) = call.trim_end().strip_suffix(')')?.split_once('(')?;
        let args = fields::split(args)?;
        let result = result.trim();
        if self.boundary.is_some() && !self.enter_payload(pid, name, &args, result)? {
            return Some(());
        }
        if self.writes.is_some() {
            return writes::record(self, pid, name, &args, result, shared_cwd);
        }
        calls::record(self, pid, name, &args, result)
    }

    fn enter_payload(&mut self, pid: u32, name: &str, args: &[&str], result: &str) -> Option<bool> {
        let (helper, payload) = self.boundary.as_mut()?;
        if self.primary != Some(pid) || matches!(name, "clone" | "clone3" | "fork" | "vfork") {
            return None;
        }
        if name != "execve" {
            return helper.as_os_str().is_empty().then_some(false);
        }
        let path = fields::quoted(args.first()?)?;
        if result != "0" {
            return None;
        }
        if !helper.as_os_str().is_empty() {
            if Path::new(&path) != helper.as_path() {
                return None;
            }
            helper.clear();
            return Some(false);
        }
        if Path::new(&path) != payload.as_path() {
            return None;
        }
        self.boundary = None;
        Some(true)
    }
}

#[cfg(test)]
pub(crate) fn read(source: impl BufRead, root: &Path, scratch: Option<PathBuf>) -> Parsed {
    decode(source, root, scratch, None, false)
}

pub(crate) fn decode(
    mut source: impl BufRead,
    root: &Path,
    scratch: Option<PathBuf>,
    boundary: Option<(PathBuf, PathBuf)>,
    record_writes: bool,
) -> Parsed {
    let mut parsed = Parsed {
        scratch,
        boundary,
        writes: record_writes.then(WriteEvidence::default),
        ..Parsed::default()
    };
    if consume(&mut source, root, &mut parsed).is_err()
        || parsed.primary_exit.is_none()
        || parsed.boundary.is_some()
        || !parsed.live.is_empty()
        || !parsed.pending.is_empty()
        || !parsed.early.is_empty()
        || !parsed.spawned.is_subset(&parsed.exited)
        || (record_writes && parsed.exited.iter().any(|&pid| !parsed.known_pid(pid)))
    {
        parsed.incomplete();
    }
    // Keep draining even on overflow so recording does not stop the workload.
    if io::copy(&mut source, &mut io::sink()).is_err() {
        parsed.incomplete();
    }
    parsed
}

fn consume(source: &mut impl BufRead, root: &Path, parsed: &mut Parsed) -> io::Result<()> {
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        let available = source.fill_buf()?;
        if available.is_empty() {
            if !line.is_empty() {
                parsed.incomplete();
            }
            return Ok(());
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let count = newline.map_or(available.len(), |i| i + 1);
        total += count;
        if total > TRACE_LIMIT || line.len() + count > LINE_LIMIT {
            parsed.incomplete();
            return Ok(());
        }
        line.extend_from_slice(&available[..count]);
        source.consume(count);
        if newline.is_some() {
            if std::str::from_utf8(&line[..line.len() - 1])
                .ok()
                .and_then(|text| parsed.line(text, total, root))
                .is_none()
            {
                parsed.incomplete();
            }
            if parsed.accesses.len() > PATH_LIMIT
                || parsed
                    .writes
                    .as_ref()
                    .is_some_and(|writes| writes.paths.len() > PATH_LIMIT)
            {
                parsed.incomplete();
                return Ok(());
            }
            line.clear();
        }
    }
}

#[cfg(test)]
mod tests;
