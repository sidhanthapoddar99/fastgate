//! Bounded decoding of strace's merged PID stream. A missing or ambiguous line poisons the trace.

mod calls;
mod early;
mod fields;
mod launch;
mod start;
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
    pub affinity: Option<Vec<u32>>,
    pub writes: Option<WriteEvidence>,
    pub read_only_denials: usize,
    primary: Option<u32>,
    live: BTreeSet<u32>,
    exited: BTreeSet<u32>,
    spawned: BTreeSet<u32>,
    pending: BTreeMap<u32, Pending>,
    early: early::Events,
    cwd: BTreeMap<u32, PathBuf>,
    shared_cwd: PeerGroups,
    shared_files: PeerGroups,
    primary_exit: Option<Option<i32>>,
    scratch: Option<PathBuf>,
    generated: BTreeSet<PathBuf>,
    generated_descriptors: BTreeSet<String>,
    pipes: BTreeSet<u64>,
    boundary: Option<(PathBuf, PathBuf)>,
    protected: bool,
    pub(super) ordinary: Option<crate::ordinary::Observing>,
    pub(crate) ordinary_gap: Option<String>,
    start: start::Start,
}

struct Pending {
    head: String,
    sharing: Sharing,
}

#[derive(Default, Clone, Copy)]
struct Sharing {
    cwd: bool,
    files: bool,
}

#[derive(Default)]
struct PeerGroups(BTreeMap<u32, u32>);

impl PeerGroups {
    fn join(&mut self, parent: u32, child: u32) {
        let group = *self.0.entry(parent).or_insert(parent);
        self.0.insert(child, group);
    }

    fn peers(&self, pid: u32) -> impl Iterator<Item = u32> + '_ {
        self.0.get(&pid).into_iter().flat_map(move |group| {
            self.0.iter().filter_map(move |(&member, owner)| {
                (member != pid && owner == group).then_some(member)
            })
        })
    }

    fn retire(&mut self, pid: u32) {
        self.0.remove(&pid);
    }
}

impl Parsed {
    fn create(&mut self, path: &Path) -> bool {
        let safe = path
            .components()
            .all(|part| !matches!(part, std::path::Component::ParentDir));
        let scratch = self
            .scratch
            .as_ref()
            .is_some_and(|root| path.starts_with(root) && root != path);
        let temp = self.ordinary.is_some()
            && path
                .strip_prefix("/tmp")
                .is_ok_and(|tail| !tail.as_os_str().is_empty());
        if safe && (scratch || temp) && !crate::forbidden(path) {
            self.generated.insert(path.to_owned());
            return true;
        }
        false
    }

    fn generated_path(&self, path: &Path) -> bool {
        path.components()
            .all(|part| !matches!(part, std::path::Component::ParentDir))
            && path.ancestors().any(|name| self.generated.contains(name))
    }

    fn access(&mut self, mut access: Access) {
        if self.ordinary.is_some() {
            if self.generated_path(&access.path) {
                let named = access.resolved.take().or_else(|| {
                    (access.presence == Presence::Present && !crate::forbidden(&access.path))
                        .then(|| access.path.canonicalize().ok())
                        .flatten()
                });
                let Some(path) = named.filter(|path| !self.generated_path(path)) else {
                    return;
                };
                access.path = path;
            }
            if let Some(ordinary) = &mut self.ordinary {
                ordinary.access(&access);
            }
        } else if access.kind == InputKind::Executable || !self.generated.contains(&access.path) {
            self.accesses.insert(access);
        }
    }

    fn mutation(&mut self, path: &Path) -> bool {
        if self.ordinary.is_some() {
            let generated = self.generated_path(path);
            self.generated.remove(path);
            generated
        } else {
            self.generated.clear();
            false
        }
    }

    pub fn matches_exit(&self, exit: Option<i32>) -> bool {
        self.primary_exit == Some(exit)
    }

    /// The trace proves the command's own program never started, so its exit is not a result.
    pub fn never_executed(&self) -> bool {
        self.start
            .never_executed(self.primary, self.primary_exit.is_some())
    }

    fn incomplete(&mut self) {
        self.faults.insert(Unkeyable::IncompleteTrace);
    }

    fn line(&mut self, line: &str, position: usize, root: &Path) -> Option<()> {
        self.start.line();
        if self.writes.is_some()
            && line
                .rsplit_once(" = ")
                .is_some_and(|(_, result)| result.starts_with("-1 EROFS "))
        {
            self.read_only_denials += 1;
        }
        let (pid, text) = line.split_once(' ')?;
        let pid: u32 = pid.parse().ok()?;
        let text = text.trim_start();
        if (self.writes.is_some() || self.ordinary.is_some())
            && self.primary.is_some()
            && !self.known_pid(pid)
        {
            self.early.hold(pid, position, text);
            return Some(());
        }
        self.event_with_reason(pid, text, root)?;
        while let Some((pid, text)) = self.early.next() {
            if self.event_with_reason(pid, &text, root).is_none() {
                self.incomplete();
            }
        }
        Some(())
    }

    fn event_with_reason(&mut self, pid: u32, text: &str, root: &Path) -> Option<()> {
        let result = self.event(pid, text, root);
        if result.is_none() && self.ordinary.is_some() && self.ordinary_gap.is_none() {
            let call = text
                .strip_prefix("<... ")
                .and_then(|text| text.split_once(' '))
                .or_else(|| text.split_once('('))
                .map(|(call, _)| call)
                .filter(|call| {
                    !call.is_empty()
                        && call.len() < 40
                        && call
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                });
            self.ordinary_gap = Some(call.map_or_else(
                || "a strace process event".into(),
                |call| format!("the strace event for {call}"),
            ));
        }
        result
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
        self.shared_cwd.retire(pid);
        self.shared_files.retire(pid);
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

    fn sharing(&self, pid: u32) -> Sharing {
        Sharing {
            cwd: self.shared_cwd.peers(pid).next().is_some(),
            files: self.shared_files.peers(pid).next().is_some(),
        }
    }

    fn change_write_cwd(&mut self, pid: u32, path: Option<PathBuf>, was_shared: bool) {
        if let Some(path) = path.filter(|_| !was_shared) {
            self.cwd.insert(pid, path);
        } else {
            self.cwd.remove(&pid);
        }
    }

    fn birth(&mut self, parent: u32, child: u32, sharing: Sharing) -> Option<()> {
        if self.known_pid(child) {
            return None;
        }
        self.spawned.insert(child);
        if !self.exited.contains(&child) {
            self.live.insert(child);
        }
        if self.writes.is_some() && sharing.files {
            self.shared_files.join(parent, child);
        }
        if self.writes.is_some() && sharing.cwd {
            self.shared_cwd.join(parent, child);
            // A peer can change cwd between the kernel resolving a relative
            // name and strace printing it. Losing the last peer doesn't
            // establish a new base or repair the base copied by a fork.
            self.cwd.remove(&parent);
            for member in self.shared_cwd.peers(parent) {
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
        let mut sharing = self.sharing(pid);
        if let Some(head) = text.strip_suffix("<unfinished ...>") {
            let pending = Pending {
                head: head.to_owned(),
                sharing,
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
            // A peer that exits while this syscall is in flight could still
            // have changed its cwd or fd table during the kernel lookup.
            sharing.cwd |= head.sharing.cwd;
            sharing.files |= head.sharing.files;
            joined = head.head + tail;
            &joined
        } else {
            text
        };
        let (call, result) = text.rsplit_once(" = ")?;
        let result = result.trim();
        let (name, args) = call.trim_end().strip_suffix(')')?.split_once('(')?;
        if self.primary == Some(pid) {
            self.start.root_call(name, result);
        }
        let args = fields::split(args)?;
        let entering = self.boundary.is_some();
        if entering && !self.enter_payload(pid, name, &args, result)? {
            return Some(());
        }
        if self.protected
            && ["-1 EACCES ", "-1 EPERM ", "-1 EROFS "]
                .into_iter()
                .any(|errno| result.starts_with(errno))
        {
            self.faults.insert(Unkeyable::SandboxDenied);
        }
        if self.protected
            && (launch::observed_sandbox(name, &args)
                || !entering && matches!(name, "execve" | "execveat"))
        {
            self.faults.insert(Unkeyable::ObservedSandbox);
        }
        if self.protected
            && matches!(name, "write" | "writev" | "fcntl" | "fcntl64")
            && launch::ordinary_output(name, &args)
        {
            return Some(());
        }
        if self.writes.is_some() {
            return writes::record(self, pid, name, &args, result, sharing);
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
        if path.as_bytes() != payload.as_os_str().as_encoded_bytes() {
            return None;
        }
        self.boundary = None;
        Some(true)
    }
}

#[cfg(test)]
pub(crate) fn read(source: impl BufRead, root: &Path, scratch: Option<PathBuf>) -> Parsed {
    decode(source, root, scratch, None, false, None)
}

pub(crate) fn decode(
    mut source: impl BufRead,
    root: &Path,
    scratch: Option<PathBuf>,
    boundary: Option<(PathBuf, PathBuf)>,
    record_writes: bool,
    ordinary: Option<crate::ordinary::Observing>,
) -> Parsed {
    let mut parsed = Parsed {
        scratch,
        ordinary,
        protected: boundary.is_some(),
        boundary,
        writes: record_writes.then(WriteEvidence::default),
        ..Parsed::default()
    };
    let read_failed = consume(&mut source, root, &mut parsed).is_err();
    if !read_failed {
        parsed.start.read_to_end();
    }
    if read_failed
        || parsed.primary_exit.is_none()
        || parsed.boundary.is_some()
        || !parsed.live.is_empty()
        || !parsed.pending.is_empty()
        || !parsed.early.is_empty()
        || !parsed.spawned.is_subset(&parsed.exited)
        || ((record_writes || parsed.ordinary.is_some())
            && parsed.exited.iter().any(|&pid| !parsed.known_pid(pid)))
    {
        parsed.incomplete();
        if parsed.ordinary.is_some() && parsed.ordinary_gap.is_none() {
            let reason = if read_failed {
                "the trace stream"
            } else if !parsed.early.is_empty() {
                "a child whose creation event was missing"
            } else if !parsed.pending.is_empty() {
                "a syscall without a matching return"
            } else {
                "a process whose exit status was missing"
            };
            parsed.ordinary_gap = Some(reason.into());
        }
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
