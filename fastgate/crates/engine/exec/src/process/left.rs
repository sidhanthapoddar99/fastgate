//! What outlived a command's own process, and how long fastgate waited for it. A command's time
//! ends with its own process, so nothing else shows this wait or what caused it.

use super::Retire;
use std::time::{Duration, Instant};

/// A shorter wait is not told, unless fastgate had to stop something. Many a helper process ends
/// just after the command that started it.
pub(super) const WORTH_SAYING: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Left {
    /// How long fastgate waited after the command's own process had ended.
    pub waited_ms: u64,
    /// The program of the first of the processes, where the system names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// fastgate stopped it, so its work may be unfinished. Else it ended by itself.
    pub stopped: bool,
    /// The case that left it, in the report of a whole target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
}

impl Left {
    /// The wait in one line, for what `whose` left running.
    pub fn said(&self, whose: &str) -> String {
        let program = self.program.as_ref().map(|name| format!("`{name}`"));
        let what = program.as_deref().unwrap_or("a process");
        let end = if self.stopped {
            ", then stopped it"
        } else {
            ""
        };
        let what = format!("{what}, which {whose} left running{end}");
        waited_for(self.waited_ms, &what)
    }
}

/// The one line that tells a wait of fastgate's own, whatever it was for.
pub(super) fn waited_for(waited_ms: u64, what: &str) -> String {
    let waited = fastgate_base::format::duration(waited_ms);
    format!("fastgate waited {waited} for {what}")
}

/// One wait for what outlived a command's own process.
pub(crate) struct Waiting {
    began: Instant,
    /// When the wait is long enough to look for what it is for.
    #[cfg(unix)]
    look_at: Duration,
    program: Option<String>,
}

impl Waiting {
    /// Begins the wait, after whose `grace` the rest is stopped.
    #[cfg(unix)]
    pub(crate) fn new(grace: Duration) -> Self {
        Self {
            began: Instant::now(),
            look_at: WORTH_SAYING.min(grace / 2),
            program: None,
        }
    }

    /// A wait since `began` whose processes this system's home does not name.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn since(began: Instant) -> Self {
        Self {
            began,
            #[cfg(unix)]
            look_at: Duration::MAX,
            program: None,
        }
    }

    /// Names the first of the `live` processes, once the wait is long enough. Called at each poll
    /// of the wait, because a process has no name after its end.
    #[cfg(unix)]
    pub(crate) fn look(&mut self, live: impl FnOnce() -> Vec<u32>) {
        if self.program.is_none() && self.began.elapsed() >= self.look_at {
            self.program = live().into_iter().find_map(program);
        }
    }

    /// What there is to say once the wait is over.
    pub(crate) fn over(self, retired: Retire) -> Option<Left> {
        let waited = self.began.elapsed();
        let stopped = retired == Retire::Killed;
        (stopped || waited >= WORTH_SAYING).then(|| Left {
            waited_ms: fastgate_base::time::millis(waited),
            program: self.program,
            stopped,
            case: None,
        })
    }
}

/// The file name of the program that a live process runs. Its words are never read, because a secret
/// can stand in them, and its own name for itself is not used, because it can write that.
#[cfg(target_os = "linux")]
pub(crate) fn program(pid: u32) -> Option<String> {
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = path.file_name()?.to_string_lossy();
    // The system adds this once the file is gone or replaced.
    Some(plain(name.strip_suffix(" (deleted)").unwrap_or(&name)))
}

#[cfg(target_os = "macos")]
pub(crate) fn program(pid: u32) -> Option<String> {
    let path = libproc::libproc::proc_pid::pidpath(pid.try_into().ok()?).ok()?;
    Some(plain(std::path::Path::new(&path).file_name()?.to_str()?))
}

#[cfg(unix)]
fn plain(name: &str) -> String {
    let mut line = String::new();
    fastgate_base::plain::line(name, &mut line);
    line
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// The name stays when an update replaces the file, and it cannot change a terminal's line.
    #[test]
    fn a_program_is_named_by_its_file_also_after_that_is_gone() {
        // A link, because a copy that another test's start still holds open cannot run.
        let own = std::env::current_exe().expect("this program");
        let dir = tempfile::tempdir_in(own.parent().expect("a folder")).expect("a folder");
        let file = dir.path().join("ser\u{1b}[31mver\n");
        std::fs::hard_link(&own, &file).expect("a program");
        let mut child = std::process::Command::new(&file)
            .args([
                "--exact",
                "process::left::tests::waits",
                "--ignored",
                "--nocapture",
            ])
            .env("FG_HELPER", "wait")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("a child");
        let before = program(child.id());
        std::fs::remove_file(&file).expect("remove the program");
        let after = program(child.id());
        drop(child.stdin.take());
        child.wait().expect("its end");
        assert_eq!(before.as_deref(), Some("server"));
        assert_eq!(after, before);
        assert_eq!(program(child.id()), None, "it has ended");
    }

    #[test]
    #[ignore = "run by the test above as a child"]
    fn waits() {
        if std::env::var_os("FG_HELPER").is_some() {
            let read = std::io::stdin().read_line(&mut String::new());
            read.expect("the end");
        }
    }
}
