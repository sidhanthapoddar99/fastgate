//! What outlived a command's own process, and how long fastgate waited for it. A command's time
//! ends with its own process, so nothing else shows this wait or what caused it.

use super::Retire;
use std::time::{Duration, Instant};

/// A shorter wait is not told, unless fastgate had to stop something. Many a helper process ends
/// just after the command that started it.
pub(super) const WORTH_SAYING: Duration = Duration::from_secs(1);

/// The most bytes of a command that a supervisor passes on, and the most characters shown.
#[cfg(target_os = "linux")]
const PASSED_ON: usize = 512;
const SHOWN: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Left {
    /// How long fastgate waited after the command's own process had ended.
    pub waited_ms: u64,
    /// The first of the processes, where the system names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// fastgate stopped it, so its work may be unfinished. Else it ended by itself.
    pub stopped: bool,
    /// The case that left it, in the report of a whole target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
}

impl Left {
    /// The same with `redact` applied to the command. It is cut only after that, because half a
    /// secret would not be found.
    pub fn shown(self, redact: impl Fn(&str) -> String) -> Self {
        let command = self.command.map(|command| {
            let mut line = String::new();
            fastgate_base::plain::line(&redact(&command).replace(['\n', '\r'], " "), &mut line);
            if let Some((at, _)) = line.char_indices().nth(SHOWN) {
                line.replace_range(at.., "…");
            }
            line
        });
        Self { command, ..self }
    }

    /// The wait in one line, for what `whose` left running.
    pub fn said(&self, whose: &str) -> String {
        let command = self.command.as_ref().map(|command| format!("`{command}`"));
        let what = command.as_deref().unwrap_or("a process");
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
    command: Option<String>,
}

impl Waiting {
    /// Begins the wait, after whose `grace` the rest is stopped.
    #[cfg(unix)]
    pub(crate) fn new(grace: Duration) -> Self {
        Self {
            began: Instant::now(),
            look_at: WORTH_SAYING.min(grace / 2),
            command: None,
        }
    }

    /// A wait since `began` whose processes this system's home does not name.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn since(began: Instant) -> Self {
        Self {
            began,
            #[cfg(unix)]
            look_at: Duration::MAX,
            command: None,
        }
    }

    /// Names the first of the `live` processes, once the wait is long enough. Called at each poll
    /// of the wait, because a process has no name after its end.
    #[cfg(unix)]
    pub(crate) fn look(&mut self, live: impl FnOnce() -> Vec<u32>) {
        if self.command.is_none() && self.began.elapsed() >= self.look_at {
            self.command = live().into_iter().find_map(command);
        }
    }

    /// What there is to say once the wait is over.
    pub(crate) fn over(self, retired: Retire) -> Option<Left> {
        let waited = self.began.elapsed();
        let stopped = retired == Retire::Killed;
        (stopped || waited >= WORTH_SAYING).then(|| Left {
            waited_ms: fastgate_base::time::millis(waited),
            command: self.command,
            stopped,
            case: None,
        })
    }
}

/// The command line of a live process, cut between two words for the same reason.
#[cfg(target_os = "linux")]
pub(crate) fn command(pid: u32) -> Option<String> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let line = String::from_utf8_lossy(&line);
    let mut length = 0;
    let fits = |word: &&str| {
        length += word.len() + 1;
        length <= PASSED_ON
    };
    let words: Vec<_> = line.split_terminator('\0').take_while(fits).collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The name of a live process. Only unsafe code could read its arguments.
#[cfg(target_os = "macos")]
pub(crate) fn command(pid: u32) -> Option<String> {
    libproc::libproc::proc_pid::name(pid.try_into().ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(command: &str, secret: &str) -> String {
        let left = Left {
            waited_ms: 10_003,
            command: Some(command.to_owned()),
            stopped: true,
            case: None,
        };
        left.shown(|text| text.replace(secret, "[redacted]"))
            .said("the case")
    }

    /// A secret is hidden whole where the shown command ends within it, and where it has lines.
    #[test]
    fn a_long_command_is_cut_after_its_secrets_are_hidden() {
        let said = shown(&format!("serve {} key-417 end", "a".repeat(108)), "key-417");
        let command = format!("serve {} [reda…", "a".repeat(108));
        assert_eq!(
            said,
            format!(
                "fastgate waited 10s for `{command}`, which the case left running, then stopped it"
            )
        );
        assert!(shown("serve one\ntwo end", "one\ntwo").contains("`serve [redacted] end`"));
        assert!(shown("sh -c a\nb\u{1b}[31m", "none").contains("`sh -c a b`"));
    }

    /// A word that does not fit is left out whole, because half a secret would not be found.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_line_is_passed_on_in_whole_words() {
        let long = "k".repeat(PASSED_ON);
        let mut child = std::process::Command::new("sh")
            .args(["-c", "echo ready; read line", "helper", &long])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("a child");
        // The kernel shows the new command line only a moment after the child started.
        let mut said = child.stdout.take().expect("its output");
        std::io::Read::read_exact(&mut said, &mut [0; 6]).expect("it runs");
        let named = command(child.id());
        drop(child.stdin.take());
        child.wait().expect("its end");
        let whole = "sh -c echo ready; read line helper";
        assert_eq!(named.as_deref(), Some(whole));
    }
}
