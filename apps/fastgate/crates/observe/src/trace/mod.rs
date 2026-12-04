//! Bounded decoding of strace's merged PID stream. A missing or ambiguous line poisons the trace.

mod calls;
mod early;
mod fields;
pub(crate) use fields::split as split_fields;
mod launch;
mod question;
mod start;
mod stream;
mod writes;
pub(crate) use question::PrivateScratch;
pub(crate) use question::wire_path;
pub use question::{AccessRequest, Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
#[cfg(test)]
pub(crate) use stream::read;
pub(crate) use stream::{TRACE_LIMIT, decode, decode_case, decode_narrow, decode_rust_producer};
pub use writes::WriteEvidence;

use crate::{InputKind, Presence, Unkeyable};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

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
    thread_groups: PeerGroups,
    primary_exit: Option<Option<i32>>,
    scratch: Option<PathBuf>,
    generated: BTreeSet<PathBuf>,
    generated_descriptors: BTreeSet<String>,
    pipes: BTreeSet<u64>,
    boundary: Option<(PathBuf, PathBuf)>,
    protected: bool,
    pub(super) ordinary: Option<crate::ordinary::Observing>,
    questions: Option<question::Asked>,
    /// The first event a cache reading, ordinary or narrow, could not use, for its refusal.
    pub(crate) gap: Option<String>,
    /// The stream position of the line being read, which orders the narrow log.
    at: usize,
    /// The stream position where this call started, before a resumed call's ending line.
    call_start: usize,
    /// The private stream reached EOF without yielding a byte.
    pub(super) empty_stream: bool,
    /// Numeric counters from the narrow reader, separate from question evidence.
    pub(crate) traffic: Option<stream::Scan>,
    start: start::Start,
}

struct Pending {
    head: String,
    sharing: Sharing,
    at: usize,
}

#[derive(Default, Clone, Copy)]
struct Sharing {
    cwd: bool,
    files: bool,
    threads: bool,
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

    /// The group `pid` shares with, named by its first member, which keeps the name after it
    /// retires.
    fn group(&self, pid: u32) -> Option<u32> {
        self.0.get(&pid).copied()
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

    /// The audited or ordinary command's own program never started.
    pub(super) fn never_executed(&self, exit: Option<i32>) -> bool {
        exit.is_some_and(|code| code != 0)
            && (self.empty_stream
                || (self.matches_exit(exit)
                    && !self.faults.contains(&Unkeyable::IncompleteTrace)
                    && self.spawned.is_empty()
                    && self.start.failed()))
    }

    fn incomplete(&mut self) {
        self.faults.insert(Unkeyable::IncompleteTrace);
    }

    /// Marks the trace incomplete and keeps `reason` when no earlier gap explains it.
    fn incomplete_because(&mut self, reason: &str) {
        self.incomplete();
        self.gap.get_or_insert_with(|| reason.into());
    }

    /// Whether events of a process are held until its parent's `clone` names it, so it starts
    /// with its parent's working directory and is known to belong to the traced tree.
    fn follows_children(&self) -> bool {
        self.writes.is_some() || self.ordinary.is_some() || self.questions.is_some()
    }

    /// Whether a refusal names the event the reading could not use.
    fn explains_gaps(&self) -> bool {
        self.ordinary.is_some() || self.questions.is_some()
    }

    fn line(&mut self, line: &str, position: usize, root: &Path) -> Option<()> {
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
        if self.follows_children() && self.primary.is_some() && !self.known_pid(pid) {
            self.early.hold(pid, position, text);
            return Some(());
        }
        self.at = position;
        self.event_with_reason(pid, text, root)?;
        while let Some((position, pid, text)) = self.early.next() {
            self.at = position;
            if self.event_with_reason(pid, &text, root).is_none() {
                self.incomplete();
            }
        }
        Some(())
    }

    fn event_with_reason(&mut self, pid: u32, text: &str, root: &Path) -> Option<()> {
        let result = self.event(pid, text, root);
        if result.is_none() && self.explains_gaps() && self.gap.is_none() {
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
            self.gap = Some(call.map_or_else(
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
        if let Some(asked) = &mut self.questions {
            asked.cargo_exit(pid);
        }
        self.exited.insert(pid);
        self.cwd.remove(&pid);
        self.shared_cwd.retire(pid);
        self.shared_files.retire(pid);
        self.thread_groups.retire(pid);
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
            threads: false,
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
        question::startup_boundary(self, parent);
        self.spawned.insert(child);
        if !self.exited.contains(&child) {
            self.live.insert(child);
        }
        if sharing.threads {
            self.thread_groups.join(parent, child);
        }
        if let Some(asked) = self.questions.as_mut() {
            asked.cargo_inherit(parent, child, sharing.files);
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
        } else {
            // The narrow log moves every sharer's working directory together, and refuses a
            // relative call that a sharer's change could race.
            if self.questions.is_some() && sharing.cwd {
                self.shared_cwd.join(parent, child);
            }
            if !self.exited.contains(&child)
                && let Some(path) = self.cwd.get(&parent).cloned()
            {
                self.cwd.entry(child).or_insert(path);
            }
        }
        self.early.claim(child);
        Some(())
    }

    fn write_cwd(&self, pid: u32) -> Option<&Path> {
        self.cwd.get(&pid).map(PathBuf::as_path)
    }

    fn call(&mut self, pid: u32, text: &str) -> Option<()> {
        self.call_start = self.at;
        let mut sharing = self.sharing(pid);
        let Some(text) = self.complete(pid, text, &mut sharing)? else {
            return Some(());
        };
        let (call, result) = text.rsplit_once(" = ")?;
        let result = result.trim();
        let (name, args) = call.trim_end().strip_suffix(')')?.split_once('(')?;
        let args = fields::split(args)?;
        if self.primary == Some(pid) {
            self.start.root_call(name, result);
        }
        let entering = self.boundary.is_some();
        if entering && !self.enter_payload(pid, name, &args, result)? {
            return Some(());
        }
        if self.protected && self.sandboxed(name, &args, result, entering) {
            return Some(());
        }
        if self.writes.is_some() {
            return writes::record(self, pid, name, &args, result, sharing);
        }
        if self.questions.is_some() {
            return question::record(self, pid, name, &args, result, sharing.files);
        }
        calls::record(self, pid, name, &args, result)
    }

    /// The whole line of a call, joining a resumed call to its head. `None` inside while the call
    /// is still in flight, and `None` outside when the halves do not match.
    fn complete<'a>(
        &mut self,
        pid: u32,
        text: &'a str,
        sharing: &mut Sharing,
    ) -> Option<Option<Cow<'a, str>>> {
        if let Some(head) = text.strip_suffix("<unfinished ...>") {
            let pending = Pending {
                head: head.to_owned(),
                sharing: *sharing,
                at: self.at,
            };
            if self.pending.insert(pid, pending).is_some() {
                return None;
            }
            return Some(None);
        }
        let Some(resume) = text.strip_prefix("<... ") else {
            return Some(Some(Cow::Borrowed(text)));
        };
        let (name, tail) = resume.split_once(" resumed>")?;
        let head = self.pending.remove(&pid)?;
        if head.head.split_once('(')?.0 != name {
            return None;
        }
        // A peer that exits while this syscall is in flight could still
        // have changed its cwd or fd table during the kernel lookup.
        sharing.cwd |= head.sharing.cwd;
        sharing.files |= head.sharing.files;
        self.call_start = head.at;
        Some(Some(Cow::Owned(head.head + tail)))
    }

    /// Records what a protected payload's call says about its sandbox, and whether the call only
    /// wrote the payload's own output, which asks nothing of the file tree.
    fn sandboxed(&mut self, name: &str, args: &[&str], result: &str, entering: bool) -> bool {
        if ["-1 EACCES ", "-1 EPERM ", "-1 EROFS "]
            .into_iter()
            .any(|errno| result.starts_with(errno))
        {
            self.faults.insert(Unkeyable::SandboxDenied);
        }
        if launch::observed_sandbox(name, args)
            || !entering && matches!(name, "execve" | "execveat")
        {
            self.faults.insert(Unkeyable::ObservedSandbox);
        }
        matches!(name, "write" | "writev" | "fcntl" | "fcntl64")
            && launch::ordinary_output(name, args)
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
mod tests;
