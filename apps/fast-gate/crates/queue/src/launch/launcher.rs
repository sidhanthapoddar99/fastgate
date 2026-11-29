//! The launcher is the
//! first program in a run's scope, and its command's parent for the run's whole life. It refuses
//! after a cancel, starts the command, and writes what came of it to its acknowledgement. While
//! the command runs it watches the floor and the cancel mark, and ends the run's whole tree when
//! either asks, or when it is sent SIGTERM, SIGINT or SIGHUP: SIGTERM, then SIGKILL after the
//! grace. Once the command exits, what it left in the run's slice gets the grace to end, then is
//! ended. So a run is watched and ended even when the program that started it is gone.
//!
//! The acknowledgement is one line per event: `started <pid> <start>`, `cancelled` or
//! `failed <why>` first; then `retired <why>` when the floor broke, `trouble <why>` when the tree
//! could not be read or signalled, `left <n>` for processes ended after the command exited, and
//! last `end <wait status>`. A missing `end` means the command's end is not known.

use super::ack::AckFile;
use super::handoff::{ExecProof, Handoff};
use super::temp::{self, Owner, TempRun};
use super::{Watch, ack_name};
use crate::machine::procs;
use crate::model::{Registration, RunId};
use crate::store::{Stage, Store};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where the run's processes are, which decides what the launcher signals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tree {
    /// The run's slice, the cgroup folder named: every process in it but the launcher.
    Slice(PathBuf),
    /// The launcher's own process group, which it leads: a run of its own without systemd.
    Group,
    /// The command alone: a run inside an enclosing run, whose tree the enclosing run ends.
    Child,
}

impl Tree {
    fn arg(&self) -> OsString {
        match self {
            Tree::Slice(dir) => {
                let mut s = OsString::from("slice:");
                s.push(dir);
                s
            }
            Tree::Group => "group".into(),
            Tree::Child => "child".into(),
        }
    }

    /// Checks that this process is where the tree says the run's processes are: inside the
    /// slice's cgroup folder, or leading its own process group.
    fn confirm(&self) -> Result<(), String> {
        match self {
            Tree::Slice(dir) => {
                let own = crate::machine::cgroup::own().map_err(|d| d.cause.clone())?;
                match own.starts_with(dir) {
                    true => Ok(()),
                    false => Err(format!(
                        "the launcher runs in {}, not in the run's slice {}",
                        own.display(),
                        dir.display()
                    )),
                }
            }
            Tree::Group => {
                let (group, me) = (rustix::process::getpgrp(), rustix::process::getpid());
                match group == me {
                    true => Ok(()),
                    false => Err("the launcher does not lead a process group of its own".into()),
                }
            }
            Tree::Child => Ok(()),
        }
    }

    fn parse(arg: &std::ffi::OsStr) -> Option<Self> {
        match arg.to_str()? {
            "group" => Some(Tree::Group),
            "child" => Some(Tree::Child),
            other => {
                let dir = Path::new(other.strip_prefix("slice:")?);
                dir.is_absolute().then(|| Tree::Slice(dir.to_path_buf()))
            }
        }
    }
}

/// The launcher's arguments after its program: what [`launcher`] reads.
pub(super) fn args(
    ack: &Path,
    cancel: &Path,
    watch: Option<&Watch>,
    slice: Option<&Path>,
    own_group: bool,
    seq: u64,
) -> Vec<OsString> {
    let tree = match (slice, own_group) {
        (Some(dir), _) => Tree::Slice(dir.to_path_buf()),
        (None, true) => Tree::Group,
        (None, false) => Tree::Child,
    };
    vec![
        ack.as_os_str().to_owned(),
        cancel.as_os_str().to_owned(),
        watch.map_or(0, |w| w.floor).to_string().into(),
        watch.map_or_else(|| "-".into(), |w| w.meminfo.clone().into_os_string()),
        tree.arg(),
        seq.to_string().into(),
    ]
}

/// A parsed call.
pub(super) struct Call {
    pub(super) ack: PathBuf,
    pub(super) cancel: PathBuf,
    pub(super) registration: Registration,
    pub(super) watch: Option<Watch>,
    pub(super) tree: Tree,
    executable: Vec<OsString>,
    command: Vec<OsString>,
}

impl Call {
    fn parse(args: &[OsString]) -> Option<Self> {
        let [ack, cancel, floor, meminfo, tree, seq, width, rest @ ..] = args else {
            return None;
        };
        let width: usize = width.to_str()?.parse().ok()?;
        let (executable, rest) = rest.split_at_checked(width)?;
        let [sep, command @ ..] = rest else {
            return None;
        };
        if sep != "--" || command.is_empty() || executable.is_empty() {
            return None;
        }
        let floor: u64 = floor.to_str()?.parse().ok()?;
        let ack = PathBuf::from(ack);
        let (run, _) = ack_name(&ack).split_once('+')?;
        let registration = Registration {
            run: RunId::new(run).ok()?,
            seq: seq.to_str()?.parse().ok()?,
        };
        Some(Self {
            ack,
            cancel: cancel.into(),
            registration,
            watch: (meminfo != "-").then(|| Watch {
                floor,
                meminfo: meminfo.into(),
            }),
            tree: Tree::parse(tree)?,
            executable: executable.to_vec(),
            command: command.to_vec(),
        })
    }
}

/// `fast-gate __launch …`: runs the command under watch and returns the launcher's exit: the
/// command's code, or 128 plus the signal that ended it; 3 after a cancel, or when it cannot write
/// its acknowledgement or watch; 2 for a malformed call; 127 when the command cannot be started.
pub fn launcher(args: &[OsString]) -> i32 {
    if let Some((entry, rest)) = args.split_first()
        && entry == super::handoff::PAYLOAD
    {
        return super::handoff::run(rest);
    }
    let Some(call) = Call::parse(args) else {
        return 2;
    };
    // Caught, so a SIGTERM sent to the run's tree reaches the launcher as a request to end it. The
    // command starts with every signal at its default, because a caught signal is reset by exec.
    let asked = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        if signal_hook::flag::register(sig, Arc::clone(&asked)).is_err() {
            return 3;
        }
    }
    let Ok(mut ack) = AckFile::claim(&call.ack, call.registration.seq) else {
        return 3;
    };
    let Some(root) = call.ack.parent().and_then(Path::parent) else {
        return 3;
    };
    let store = match Store::for_launcher(root) {
        Ok(store) => store,
        Err(d) => {
            let _ = ack.line(&format!("failed {}", d.cause));
            return 3;
        }
    };
    let temp_root = if call.tree == Tree::Child {
        None
    } else {
        match TempRun::root().and_then(|p| temp::sweep(&p).map(|()| p)) {
            Ok(root) => Some(root),
            Err(e) => {
                let _ = ack.line(&format!(
                    "failed private RAM temporary space is unavailable: {e}"
                ));
                return 3;
            }
        }
    };
    let Attached {
        mut child,
        proof,
        temp,
    } = match call.start(&store, &asked, temp_root.as_deref()) {
        Ok(Some(attached)) => attached,
        Ok(None) => {
            let _ = ack.line("cancelled");
            return 3;
        }
        Err(why) => {
            let _ = ack.line(&format!("failed {why}"));
            return 3;
        }
    };
    match proof.confirm() {
        Ok(true) => {}
        Ok(false) => {
            super::handoff::stop(child);
            let _ = ack.line("failed the payload executable could not be started");
            return 3;
        }
        Err(why) => {
            super::handoff::stop(child);
            let _ = ack.line("unknown");
            let _ = ack.line(&format!(
                "trouble the payload exec could not be confirmed: {why}"
            ));
            return 3;
        }
    }
    let pid = child.id();
    let (line, troubled) = match procs::start_of(pid) {
        Some(start) => (format!("started {pid} {start}"), false),
        None => ("unknown".to_owned(), true),
    };
    let written = ack.line(&line).is_ok();
    super::supervise::run(
        &call,
        &store,
        &mut child,
        &mut ack,
        &asked,
        temp,
        troubled || !written,
    )
}

struct Attached {
    child: Child,
    proof: ExecProof,
    temp: Option<TempRun>,
}

impl Call {
    /// The final launch decision, including spawn, shares the lock with cancel.
    /// An unattached launcher has no right to start after its starter's lease lock drops.
    fn start(
        &self,
        store: &Store,
        asked: &AtomicBool,
        temp_root: Option<&Path>,
    ) -> Result<Option<Attached>, String> {
        let a = store.admission().map_err(|d| d.cause)?;
        store.check_pinned().map_err(|d| d.cause)?;
        let run = &self.registration.run;
        if store.cancel_path(run) != self.cancel {
            return Err("the cancel path does not belong to this registration".into());
        }
        let record = store
            .registered_launch(&self.registration)
            .map_err(|d| d.cause)?;
        if store.cancelled(&self.registration).map_err(|d| d.cause)?
            || asked.load(Ordering::Relaxed)
        {
            return Ok(None);
        }
        self.tree.confirm()?;
        let inherited_watch = if self.tree == Tree::Child {
            Self::confirm_inherited(&record)?;
            let parent = store
                .read_lease(&store.lease_path(run))
                .map_err(|d| d.cause)?
                .filter(|lease| lease.ticket.registration() == self.registration)
                .ok_or("the enclosing lease disappeared")?;
            Some(Watch::for_lease(&parent))
        } else {
            None
        };
        if let Some(watch) = inherited_watch.as_ref().or(self.watch.as_ref()) {
            store
                .memory_allows_start(&self.registration, watch)
                .map_err(|d| d.cause)?;
        }
        let temp = match (&self.tree, temp_root) {
            (Tree::Child, None) => None,
            (tree, Some(root)) => {
                let owner = match tree {
                    Tree::Slice(dir) => Owner::Slice(dir.clone()),
                    Tree::Group => {
                        let (pid, birth) = procs::this_process().map_err(|d| d.cause)?;
                        Owner::Group(pid, birth)
                    }
                    Tree::Child => return Err("an inherited launch has its own temp root".into()),
                };
                let budget = self.attach(store, &a, record)?;
                Some(
                    TempRun::start(root, self.registration.clone(), owner, budget).map_err(
                        |e| format!("private RAM temporary space could not be claimed: {e}"),
                    )?,
                )
            }
            _ => return Err("private RAM temporary space was not prepared".into()),
        };
        let attached = self.spawn_payload(temp)?;
        drop(a);
        Ok(Some(attached))
    }

    fn attach(
        &self,
        store: &Store,
        a: &crate::store::Admission,
        mut record: crate::store::LaunchRecord,
    ) -> Result<u64, String> {
        let run = &self.registration.run;
        if record.stage != Stage::Launching || record.ack.as_deref() != Some(ack_name(&self.ack)) {
            return Err("the registration does not own this launch".into());
        }
        if crate::store::liveness(&store.lease_path(run)) != crate::store::Liveness::Alive {
            return Err("the starter no longer holds the lease".into());
        }
        let supervisor = procs::this_process().map_err(|d| d.cause)?;
        record.supervisor = Some(supervisor);
        match &self.tree {
            Tree::Slice(dir) if record.slice_dir.as_ref() == Some(dir) => {}
            Tree::Group if record.slice_dir.is_none() => {
                record.group = Some(supervisor);
            }
            _ => return Err("the launch record names another tree".into()),
        }
        let lease = store
            .read_lease(&store.lease_path(run))
            .map_err(|d| d.cause)?
            .ok_or_else(|| "the launch lease disappeared".to_owned())?;
        crate::machine::cgroup::verify_grant(&lease.ticket.bounds, lease.grant.memory)
            .map_err(|d| d.cause)?;
        if let Tree::Slice(dir) = &self.tree {
            crate::scope::verify_memory_cap(dir, lease.grant.memory)?;
            let slice = crate::scope::Slice::from_dir(dir).ok_or("the launch slice is invalid")?;
            if record.slice.as_deref() != Some(slice.name.as_str()) {
                return Err("the launch record names another slice".into());
            }
            // Scope placement may have realized more controllers on this slice. This is
            // the last write, before anyone starts. Losing the group after this is a fault.
            crate::scope::set_oom_group(dir)?;
            slice.verify_oom_group()?;
        }
        // Publish the attached tree before forking the command. If this process dies
        // between the write and spawn, recovery will observe an empty tree.
        record.stage = Stage::Running;
        store.write_launch(a, run, &record).map_err(|d| d.cause)?;
        Ok(lease.grant.memory)
    }

    fn spawn_payload(&self, temp: Option<TempRun>) -> Result<Attached, String> {
        let handoff = Handoff::prepare(&self.ack).map_err(|e| e.to_string())?;
        let mut cmd = handoff.command(&self.executable, &self.command);
        if let Some(temp) = &temp {
            temp.env(&mut cmd);
        }
        if self.tree == Tree::Group {
            let path = crate::machine::group::witness_dir(&self.ack);
            std::fs::create_dir(&path).map_err(|e| format!("group witness folder: {e}"))?;
            let pid = rustix::process::getpid();
            rustix::process::set_child_subreaper(Some(pid))
                .map_err(|e| format!("the launcher could not adopt orphaned descendants: {e}"))?;
        }
        let child =
            super::handoff::spawn(cmd, super::handoff::SPAWN_TIMEOUT).map_err(|e| e.to_string())?;
        let proof = match handoff.authorize(child.id()) {
            Ok(proof) => proof,
            Err(e) => {
                super::handoff::stop(child);
                return Err(e.to_string());
            }
        };
        Ok(Attached { child, proof, temp })
    }

    fn confirm_inherited(record: &crate::store::LaunchRecord) -> Result<(), String> {
        if let Some(dir) = &record.slice_dir {
            return Tree::Slice(dir.clone()).confirm();
        }
        if crate::machine::group::within(record)? {
            return Ok(());
        }
        Err("the launcher is outside its enclosing run".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_outside_its_tree_says_so() {
        let elsewhere = Tree::Slice(PathBuf::from("/sys/fs/cgroup/no-such.slice"));
        assert!(
            elsewhere
                .confirm()
                .expect_err("not in that slice")
                .contains("not in the run's slice")
        );
        let own = crate::machine::cgroup::own().expect("a cgroup");
        assert!(Tree::Slice(own).confirm().is_ok());
        // The test harness does not start each test in a process group of its own.
        let leads = rustix::process::getpgrp() == rustix::process::getpid();
        assert_eq!(Tree::Group.confirm().is_ok(), leads);
    }

    #[test]
    fn a_call_names_its_tree_and_a_malformed_one_is_refused() {
        let dir = Path::new("/q");
        let mut v = args(
            &dir.join("run+1.ack"),
            &dir.join("c"),
            None,
            Some(Path::new("/sys/x")),
            true,
            1,
        );
        v.extend(["1", "/bin/true", "--", "true"].map(Into::into));
        let call = Call::parse(&v).expect("parses");
        assert_eq!(call.tree, Tree::Slice("/sys/x".into()));
        assert_eq!(call.watch, None);
        v.retain(|a| a != "--");
        assert!(Call::parse(&v).is_none(), "no `--`");
        assert!(Tree::parse("slice:relative".as_ref()).is_none());
    }
}
