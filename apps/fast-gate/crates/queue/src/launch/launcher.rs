//! The launcher, `fast-gate __launch <ack> <cancel> <floor> <meminfo> <tree> -- <command>`: the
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

use super::{GRACE, POLL, Watch};
use crate::machine::{members, procs};
use rustix::process::{Pid, Signal};
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// How the command's start went, the acknowledgement's first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Start {
    /// The command started, as process `pid` with start time `start`.
    Started(u32, u64),
    Cancelled,
    Failed(String),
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
        "--".into(),
    ]
}

/// A parsed call.
struct Call {
    ack: PathBuf,
    cancel: PathBuf,
    watch: Option<Watch>,
    tree: Tree,
    command: Vec<OsString>,
}

impl Call {
    fn parse(args: &[OsString]) -> Option<Self> {
        let [ack, cancel, floor, meminfo, tree, sep, command @ ..] = args else {
            return None;
        };
        if sep != "--" || command.is_empty() {
            return None;
        }
        let floor: u64 = floor.to_str()?.parse().ok()?;
        Some(Self {
            ack: ack.into(),
            cancel: cancel.into(),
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
    let Ok(mut ack) = AckFile::create(&call.ack) else {
        return 3;
    };
    if call.cancel.exists() {
        let _ = ack.line("cancelled");
        return 3;
    }
    // The run's liveness is read where the starter expects its processes to be: a command started
    // anywhere else would look gone while it runs.
    if let Err(why) = call.tree.confirm() {
        let _ = ack.line(&format!("failed {why}"));
        return 3;
    }
    let mut child = match Command::new(&call.command[0])
        .args(&call.command[1..])
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = ack.line(&format!("failed {e}"));
            return 127;
        }
    };
    let pid = child.id();
    // The command's start time names it among processes; without it, nothing could tell it from
    // a later process with its ID, so it does not run.
    let Some(start) = procs::start_of(pid) else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = ack.line("failed its start time could not be read");
        return 3;
    };
    if ack.line(&format!("started {pid} {start}")).is_err() {
        // Nothing would know the command runs, so it does not.
        let _ = child.kill();
        let _ = child.wait();
        return 3;
    }
    Supervisor {
        call: &call,
        child: &mut child,
        ack: &mut ack,
        asked: &asked,
    }
    .run()
}

/// The launcher's watch over a started command.
struct Supervisor<'a> {
    call: &'a Call,
    child: &'a mut Child,
    ack: &'a mut AckFile,
    asked: &'a AtomicBool,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        let Ok(pidfd) = procs::pin(self.child.id()) else {
            let _ = self.ack.line("trouble the command could not be watched");
            return self.finish(true);
        };
        // When the end was asked for, and whether SIGKILL has gone out.
        let mut ending: Option<(Instant, bool)> = None;
        let mut exited: Option<Instant> = None;
        loop {
            if exited.is_some() {
                std::thread::sleep(POLL);
            } else if procs::exited_within(&pidfd, POLL) {
                exited = Some(Instant::now());
            }
            match ending {
                None => {
                    if let Some(retire) = self.why_end() {
                        if let Some(why) = retire {
                            let _ = self.ack.line(&format!("retired {why}"));
                        }
                        self.signal(Signal::TERM);
                        ending = Some((Instant::now(), false));
                    }
                }
                Some((at, false)) if at.elapsed() > GRACE => {
                    self.signal(Signal::KILL);
                    ending = Some((at, true));
                }
                // SIGKILL went out a grace ago and something is still there: the launcher stops
                // waiting, and says so, so the starter finds the tree and keeps the lease.
                Some((at, true)) if at.elapsed() > GRACE * 2 => {
                    let _ = self.ack.line("trouble the run did not end on SIGKILL");
                    if exited.is_none() {
                        return 3;
                    }
                    return self.finish(true);
                }
                Some(_) => {}
            }
            if let Some(at) = exited {
                match self.others() {
                    Ok(0) => return self.finish(ending.is_some_and(|(_, k)| k)),
                    // What the command left gets the grace, then is ended like a cancel.
                    Ok(n) if ending.is_none() && at.elapsed() > GRACE => {
                        let _ = self.ack.line(&format!("left {n}"));
                        self.signal(Signal::TERM);
                        ending = Some((Instant::now(), false));
                    }
                    Ok(_) => {}
                    Err(why) => {
                        let _ = self.ack.line(&format!("trouble {why}"));
                        return self.finish(true);
                    }
                }
            }
        }
    }

    /// Why the run must end now: `Some(None)` for a cancel or a signal, `Some(Some(why))` when the
    /// floor broke, `None` to go on.
    fn why_end(&self) -> Option<Option<String>> {
        if self.asked.load(Ordering::Relaxed) || self.call.cancel.exists() {
            return Some(None);
        }
        self.call.watch.as_ref().and_then(Watch::breached).map(Some)
    }

    /// How many processes of the run are left besides the launcher and its exited command.
    fn others(&self) -> Result<usize, String> {
        match &self.call.tree {
            Tree::Slice(dir) => {
                let me = std::process::id();
                let child = self.child.id();
                Ok(members::members(dir)?
                    .into_iter()
                    .filter(|p| *p != me && *p != child)
                    .count())
            }
            // Without a slice, what the command leaves in the group keeps the lease through the
            // group, and is not waited for.
            Tree::Group | Tree::Child => Ok(0),
        }
    }

    /// Signals the run's tree. A failure is written down, so the starter never reads it as ended.
    fn signal(&mut self, sig: Signal) {
        let me = std::process::id();
        let child = Pid::from_raw(self.child.id() as i32);
        let sent = match (&self.call.tree, child) {
            (Tree::Slice(dir), _) => members::signal(dir, sig, Some(me)).map(drop),
            // The launcher leads the group and catches SIGTERM; SIGKILL goes to the command now
            // and to the rest of the group as the launcher's last act.
            (Tree::Group, Some(_)) if sig == Signal::TERM => {
                rustix::process::kill_current_process_group(sig).map_err(|e| e.to_string())
            }
            // The command is this process's child and not reaped yet, so its ID is its own.
            (_, Some(p)) => match rustix::process::kill_process(p, sig) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            (_, None) => Err("the command has no process ID".to_owned()),
        };
        if let Err(why) = sent {
            let _ = self
                .ack
                .line(&format!("trouble the run could not be signalled: {why}"));
        }
    }

    /// Reaps the command, writes its end, and returns the launcher's exit. `killed` says the group
    /// had SIGKILL coming, which reaches the rest of a group only now.
    fn finish(self, killed: bool) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                let _ = self
                    .ack
                    .line(&format!("trouble the command could not be reaped: {e}"));
                return 3;
            }
        };
        if self
            .ack
            .line(&format!("end {}", status.into_raw()))
            .is_err()
        {
            return 3;
        }
        if killed && self.call.tree == Tree::Group {
            let _ = rustix::process::kill_current_process_group(Signal::KILL);
        }
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
    }
}

/// The acknowledgement, created once and never through a link, written one whole line at a time.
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

    fn line(&mut self, text: &str) -> std::io::Result<()> {
        let one = text.replace('\n', " ");
        self.0.write_all(format!("{one}\n").as_bytes())
    }
}

/// What the launcher at `path` wrote: `None` when it wrote nothing yet. One that cannot be read,
/// or holds a line this fast-gate does not know, is an error.
pub(super) fn read_ack(path: &Path) -> Result<Option<Ack>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} cannot be read: {e}", path.display())),
    };
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return Ok(None);
    };
    let odd = |line: &str| format!("{} holds `{line}`", path.display());
    let start = match first.split_once(' ') {
        None if first == "cancelled" => Start::Cancelled,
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
            Some(("end", raw)) => {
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
        assert!(read_ack(&odd).is_err());
        assert_eq!(read_ack(&dir.path().join("none.ack")), Ok(None));
        std::fs::write(&odd, "started 1 2\nretired low\nend 3840\n").expect("write");
        let read = read_ack(&odd).expect("reads").expect("written");
        assert_eq!(read.start, Start::Started(1, 2));
        assert_eq!(read.retired.as_deref(), Some("low"));
        assert_eq!(read.end.and_then(|s| s.code()), Some(15));
    }

    #[test]
    fn a_call_names_its_tree_and_a_malformed_one_is_refused() {
        let dir = Path::new("/q");
        let mut v = args(
            &dir.join("a"),
            &dir.join("c"),
            None,
            Some(Path::new("/sys/x")),
            true,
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
