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

use super::{GRACE, POLL, Watch, ack_name};
use crate::machine::{members, procs};
use crate::model::{Registration, RunId};
use crate::store::{Stage, Store};
use rustix::process::{Pid, Signal};
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// How the command's start went, the acknowledgement's first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Start {
    /// The command started, as process `pid` with start time `start`.
    Started(u32, u64),
    Cancelled,
    Failed(String),
    Uncertain,
}

/// What the launcher wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ack {
    pub start: Start,
    pub retired: Option<String>,
    pub trouble: Option<String>,
    pub left: usize,
    pub end: Option<ExitStatus>,
}

/// Where the run's processes are, which decides what the launcher signals.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tree {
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
        "--".into(),
    ]
}

/// A parsed call.
struct Call {
    ack: PathBuf,
    cancel: PathBuf,
    registration: Registration,
    watch: Option<Watch>,
    tree: Tree,
    command: Vec<OsString>,
}

impl Call {
    fn parse(args: &[OsString]) -> Option<Self> {
        let [ack, cancel, floor, meminfo, tree, seq, sep, command @ ..] = args else {
            return None;
        };
        if sep != "--" || command.is_empty() {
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
            watch: (floor > 0).then(|| Watch {
                floor,
                meminfo: meminfo.into(),
            }),
            tree: Tree::parse(tree)?,
            command: command.to_vec(),
        })
    }
}

/// `fast-gate __launch …`: runs the command under watch and returns the launcher's exit: the
/// command's code, or 128 plus the signal that ended it; 3 after a cancel, or when it cannot write
/// its acknowledgement or watch; 2 for a malformed call; 127 when the command cannot be started.
pub fn launcher(args: &[OsString]) -> i32 {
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
    let mut child = match Store::for_launcher(root)
        .map_err(|d| d.cause)
        .and_then(|store| call.start(&store, &asked))
    {
        Ok(Some(child)) => child,
        Ok(None) => {
            let _ = ack.line("cancelled");
            return 3;
        }
        Err(why) => {
            let _ = ack.line(&format!("failed {why}"));
            return 3;
        }
    };
    let pid = child.id();
    let (line, troubled) = match procs::start_of(pid) {
        Some(start) => (format!("started {pid} {start}"), false),
        None => ("unknown".to_owned(), true),
    };
    let written = ack.line(&line).is_ok();
    let mut supervisor = Supervisor {
        call: &call,
        child: &mut child,
        ack: &mut ack,
        asked: &asked,
        troubled: false,
    };
    if troubled || !written {
        supervisor.trouble("the spawned command's identity could not be recorded");
        asked.store(true, Ordering::Relaxed);
    }
    supervisor.run()
}

impl Call {
    /// The final launch decision, including spawn, shares the lock with cancel and recovery.
    /// An unattached launcher has no right to start after its starter's lease lock drops.
    fn start(&self, store: &Store, asked: &AtomicBool) -> Result<Option<Child>, String> {
        let a = store.admission().map_err(|d| d.cause)?;
        store.check_pinned().map_err(|d| d.cause)?;
        let run = &self.registration.run;
        if store.cancel_path(run) != self.cancel {
            return Err("the cancel path does not belong to this registration".into());
        }
        let mut record = store
            .registered_launch(&self.registration)
            .map_err(|d| d.cause)?;
        if store.cancelled(run).map_err(|d| d.cause)? || asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        self.tree.confirm()?;
        if self.tree == Tree::Child {
            self.confirm_inherited(&record)?;
        } else {
            if record.stage != Stage::Launching
                || record.ack.as_deref() != Some(ack_name(&self.ack))
            {
                return Err("the registration does not own this launch".into());
            }
            if crate::store::liveness(&store.lease_path(run)) != crate::store::Liveness::Alive {
                return Err("the starter no longer holds the lease".into());
            }
            match &self.tree {
                Tree::Slice(dir) if record.slice_dir.as_ref() == Some(dir) => {}
                Tree::Group if record.slice_dir.is_none() => {
                    record.group = Some(procs::this_process().map_err(|d| d.cause)?);
                }
                _ => return Err("the launch record names another tree".into()),
            }
            // Publish the attached tree before forking the command. If this process dies
            // between the write and spawn, recovery will observe an empty tree.
            record.stage = Stage::Running;
            store.write_launch(&a, run, &record).map_err(|d| d.cause)?;
        }
        Command::new(&self.command[0])
            .args(&self.command[1..])
            .spawn()
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn confirm_inherited(&self, record: &crate::store::LaunchRecord) -> Result<(), String> {
        if let Some(dir) = &record.slice_dir {
            return Tree::Slice(dir.clone()).confirm();
        }
        let group = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
        if record.group.is_some_and(|(leader, _)| leader == group) {
            return Ok(());
        }
        Err("the launcher is outside its enclosing run".into())
    }
}

/// The launcher's watch over a started command.
struct Supervisor<'a> {
    call: &'a Call,
    child: &'a mut Child,
    ack: &'a mut AckFile,
    asked: &'a AtomicBool,
    troubled: bool,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        // When the end was asked for, and whether SIGKILL has gone out.
        let mut ending: Option<(Instant, bool)> = None;
        let mut exited: Option<Instant> = None;
        let pidfd = match procs::pin(self.child.id()) {
            Ok(fd) => Some(fd),
            Err(why) => {
                self.trouble(&why);
                self.end_now(&mut ending, None);
                None
            }
        };
        loop {
            if exited.is_some() {
                std::thread::sleep(POLL);
            } else if self.child_exited(pidfd.as_ref()) {
                exited = Some(Instant::now());
            }
            if ending.is_none() {
                match self.why_end() {
                    Ok(Some(retire)) => self.end_now(&mut ending, retire.as_deref()),
                    Ok(None) => {}
                    Err(why) => {
                        self.trouble(&why);
                        self.end_now(&mut ending, None);
                    }
                }
            }
            if let Some(at) = exited {
                match self.others() {
                    Ok(0) => return self.finish(),
                    Ok(n) if ending.is_none() && at.elapsed() > GRACE => {
                        let _ = self.ack.line(&format!("left {n}"));
                        self.end_now(&mut ending, None);
                    }
                    Ok(_) => {}
                    Err(why) => {
                        self.trouble(&why);
                        if ending.is_none() {
                            self.end_now(&mut ending, None);
                        }
                    }
                }
            }
            match ending {
                Some((at, false)) if at.elapsed() > GRACE => {
                    self.signal(Signal::KILL);
                    ending = Some((at, true));
                }
                Some((at, true)) if at.elapsed() > GRACE * 2 => {
                    self.trouble("the run could not be verified gone after SIGKILL");
                    return 3;
                }
                _ => {}
            }
        }
    }

    fn child_exited(&mut self, pidfd: Option<&rustix::fd::OwnedFd>) -> bool {
        if let Some(fd) = pidfd {
            return procs::exited_within(fd, POLL);
        }
        std::thread::sleep(POLL);
        match self.child.try_wait() {
            Ok(status) => status.is_some(),
            Err(e) => {
                self.trouble(&format!("the command could not be waited for: {e}"));
                false
            }
        }
    }

    fn trouble(&mut self, why: &str) {
        if !self.troubled {
            let _ = self.ack.line(&format!("trouble {why}"));
        }
        self.troubled = true;
    }

    fn end_now(&mut self, ending: &mut Option<(Instant, bool)>, retire: Option<&str>) {
        if let Some(why) = retire {
            let _ = self.ack.line(&format!("retired {why}"));
        }
        self.signal(Signal::TERM);
        *ending = Some((Instant::now(), false));
    }

    /// Why the run must end now: `Some(None)` for a cancel or a signal, `Some(Some(why))` when the
    /// floor broke, `None` to go on.
    fn why_end(&self) -> Result<Option<Option<String>>, String> {
        if self.asked.load(Ordering::Relaxed) {
            return Ok(Some(None));
        }
        match crate::bounded_io::text(&self.call.cancel) {
            Ok(_) => return Ok(Some(None)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("the cancel mark could not be read: {e}")),
        }
        Ok(self.call.watch.as_ref().and_then(Watch::breached).map(Some))
    }

    /// How many live processes of the run are left besides the launcher and its exited command.
    fn others(&self) -> Result<usize, String> {
        let ours = match &self.call.tree {
            Tree::Slice(dir) => members::members(dir)?,
            Tree::Group => procs::group_members()?,
            Tree::Child => return Ok(0),
        };
        let me = std::process::id();
        let child = self.child.id();
        Ok(ours.into_iter().filter(|p| *p != me && *p != child).count())
    }

    /// Signals the verified tree. Signal failures take precedence over later exit status.
    fn signal(&mut self, sig: Signal) {
        let me = std::process::id();
        let sent = match &self.call.tree {
            Tree::Slice(dir) => members::signal(dir, sig, Some(me)).map(drop),
            Tree::Group => procs::signal_group_members(sig),
            Tree::Child => signal_child(self.child.id(), sig),
        };
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }

    fn finish(mut self) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                self.trouble(&format!("the command could not be reaped: {e}"));
                return 3;
            }
        };
        if self
            .ack
            .line(&format!("end {}", status.into_raw()))
            .is_err()
            || self.troubled
        {
            return 3;
        }
        exit_code(status)
    }
}

fn signal_child(pid: u32, sig: Signal) -> Result<(), String> {
    // The command is this process's child and is not reaped yet.
    let p = Pid::from_raw(pid as i32).ok_or_else(|| "the command has no process ID".to_owned())?;
    match rustix::process::kill_process(p, sig) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub(super) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Reserve before spawning. Exclusive creation, a process-local counter and the durable sequence
/// keep simultaneous launches, including ones sharing an inherited registration, independent.
pub(super) fn reserve_ack(
    store: &Store,
    registration: &Registration,
) -> fast_gate_diag::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = std::path::absolute(store.dir("launch"))
        .map_err(|e| crate::store::io(store.root(), "resolved", &e))?;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "{}+{:x}-{:x}-{n:x}.ack",
            registration.run,
            std::process::id(),
            crate::model::now_ms()
        );
        let path = parent.join(name);
        match AckFile::create(&path) {
            Ok(mut file) => {
                file.line(&owner(&path, registration.seq))
                    .map_err(|e| crate::store::io(&path, "reserved", &e))?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(crate::store::io(&path, "reserved", &e)),
        }
    }
}

fn owner(path: &Path, seq: u64) -> String {
    format!("owner {seq} {}", ack_name(path))
}

/// A reserved acknowledgement is claimed once and then receives complete event lines.
struct AckFile(std::fs::File);

impl AckFile {
    fn create(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .append(true)
            .create_new(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(path)
            .map(Self)
    }

    fn claim(path: &Path, seq: u64) -> std::io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .custom_flags(flags.bits() as i32)
            .open(path)?;
        if !file.metadata()?.is_file() || file.try_lock().is_err() {
            return Err(std::io::Error::other(
                "the acknowledgement is busy or invalid",
            ));
        }
        let reserved = format!(
            "{}
",
            owner(path, seq)
        );
        let bytes =
            crate::bounded_io::bytes(&file, reserved.len(), crate::bounded_io::READ_TIMEOUT)?;
        if bytes != reserved.as_bytes() {
            return Err(std::io::Error::other(
                "the acknowledgement has another owner",
            ));
        }
        let mut file = Self(file);
        file.line("ready")?;
        Ok(file)
    }

    fn line(&mut self, text: &str) -> std::io::Result<()> {
        let one = text.replace('\n', " ");
        self.0.write_all(format!("{one}\n").as_bytes())
    }
}

/// What the launcher at `path` wrote: `None` when it wrote nothing yet. One that cannot be read,
/// or holds a line this fast-gate does not know, is an error.
pub(super) fn read_ack(path: &Path, seq: u64) -> Result<Option<Ack>, String> {
    let text = match crate::bounded_io::text(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} cannot be read: {e}", path.display())),
    };
    let mut lines = text.lines();
    if lines.next() != Some(owner(path, seq).as_str()) {
        return Err(format!(
            "{} holds another launch's acknowledgement",
            path.display()
        ));
    }
    match lines.next() {
        Some("ready") => {}
        None => return Ok(None),
        _ => return Err(format!("{} was not claimed by a launcher", path.display())),
    }
    let Some(first) = lines.next() else {
        return Ok(None);
    };
    let odd = |line: &str| format!("{} holds `{line}`", path.display());
    let start = match first.split_once(' ') {
        None if first == "cancelled" => Start::Cancelled,
        None if first == "unknown" => Start::Uncertain,
        Some(("failed", why)) => Start::Failed(why.to_owned()),
        Some(("started", rest)) => {
            let (pid, start) = rest.split_once(' ').ok_or_else(|| odd(first))?;
            let pid = pid.parse().map_err(|_| odd(first))?;
            Start::Started(pid, start.parse().map_err(|_| odd(first))?)
        }
        _ => return Err(odd(first)),
    };
    let mut ack = Ack {
        start,
        retired: None,
        trouble: None,
        left: 0,
        end: None,
    };
    for line in lines {
        match line.split_once(' ') {
            Some(("retired", why)) => ack.retired = Some(why.to_owned()),
            Some(("trouble", why)) => ack.trouble = Some(why.to_owned()),
            Some(("left", n)) => ack.left = n.parse().map_err(|_| odd(line))?,
            Some(("end", raw))
                if ack.end.is_none()
                    && matches!(ack.start, Start::Started(..) | Start::Uncertain) =>
            {
                ack.end = Some(ExitStatus::from_raw(raw.parse().map_err(|_| odd(line))?));
            }
            _ => return Err(odd(line)),
        }
    }
    Ok(Some(ack))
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
    fn an_acknowledgement_is_never_written_through_a_link_and_an_odd_one_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let target = dir.path().join("target");
        std::fs::write(&target, b"keep").expect("write");
        let ack = dir.path().join("a.ack");
        std::os::unix::fs::symlink(&target, &ack).expect("link");
        assert!(AckFile::create(&ack).is_err());
        assert_eq!(std::fs::read(&target).expect("read"), b"keep");
        let odd = dir.path().join("odd.ack");
        std::fs::write(&odd, "started 1 2\nsomething else\n").expect("write");
        assert!(read_ack(&odd, 1).is_err());
        assert_eq!(read_ack(&dir.path().join("none.ack"), 1), Ok(None));
        let text = format!(
            "{}\nready\nstarted 1 2\nretired low\nend 3840\n",
            owner(&odd, 1)
        );
        std::fs::write(&odd, text).expect("write");
        let read = read_ack(&odd, 1).expect("reads").expect("written");
        assert_eq!(read.start, Start::Started(1, 2));
        assert_eq!(read.retired.as_deref(), Some("low"));
        assert_eq!(read.end.and_then(|s| s.code()), Some(15));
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
        v.push("true".into());
        let call = Call::parse(&v).expect("parses");
        assert_eq!(call.tree, Tree::Slice("/sys/x".into()));
        assert_eq!(call.watch, None);
        v.retain(|a| a != "--");
        assert!(Call::parse(&v).is_none(), "no `--`");
        assert!(Tree::parse("slice:relative".as_ref()).is_none());
    }
}
