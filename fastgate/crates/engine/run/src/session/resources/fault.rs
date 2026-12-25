//! Why a resource could not serve its test, with the last lines of the command that failed. A
//! command's output is kept only while it runs, and read only when it failed.
use crate::process::redact::Redactor;
use crate::session::{
    Request, StopReason, faulted,
    target::{In, Leaf, Outcome},
};
use fastgate_diag::{Code, Diagnostic, codes::run::CANNOT_START};
use fastgate_exec::isolation::{KILLED_FOR_MEMORY, killed_for_memory};
use fastgate_exec::process::capture::{Failed, Sink};
use serde::{Deserialize, Serialize};
use std::{
    cell::OnceCell,
    fs::File,
    io::{PipeReader, Read, Seek, SeekFrom},
    path::Path,
    process::Command,
    sync::mpsc,
    time::Duration,
};

/// The last lines shown of a failed command.
const LINES: usize = 15;
/// The most of the end of its output that is read for them.
const TAIL: usize = 64 * 1024;
/// How long the end of a finished server's output may take to arrive. Only a process that left the
/// server's tree can still hold it.
const END: Duration = Duration::from_secs(1);

/// A cause, and what the command behind it printed last, with that command's secrets hidden.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceFault {
    why: String,
    said: Vec<String>,
}

pub(super) type Result<T> = std::result::Result<T, ResourceFault>;

impl From<Diagnostic> for ResourceFault {
    fn from(error: Diagnostic) -> Self {
        Self::new(error.cause, error.notes)
    }
}

impl From<String> for ResourceFault {
    fn from(why: String) -> Self {
        Self {
            why,
            said: Vec::new(),
        }
    }
}

impl From<&str> for ResourceFault {
    fn from(why: &str) -> Self {
        why.to_owned().into()
    }
}

impl ResourceFault {
    pub(super) fn new(why: impl Into<String>, said: Vec<String>) -> Self {
        Self {
            why: why.into(),
            said,
        }
    }

    /// This fault, then what went wrong after it. A server that ended is found again when the rest
    /// is retired, and says nothing new then.
    pub(super) fn then(mut self, more: impl IntoIterator<Item = Self>) -> Self {
        for next in more {
            if self.why.contains(&next.why) && next.said.iter().all(|l| self.said.contains(l)) {
                continue;
            }
            self.why = format!("{}. {}", self.why, next.why);
            self.said.extend(next.said);
        }
        self
    }

    /// An error of all `faults`, in their order, when there are any.
    pub(super) fn any(faults: Vec<Self>) -> Result<()> {
        let mut faults = faults.into_iter();
        faults
            .next()
            .map_or(Ok(()), |first| Err(first.then(faults)))
    }

    /// Whether it says that the service was killed for memory.
    pub(super) fn is_kill(&self) -> bool {
        killed_for_memory(&self.why)
    }

    pub(super) fn within(mut self, wrap: impl FnOnce(&str) -> String) -> Self {
        self.why = wrap(&self.why);
        self
    }

    /// This fault with `note` in place of what the command printed, if it printed anything.
    pub(super) fn withheld(mut self, note: &str) -> Self {
        if !self.said.is_empty() {
            self.said = vec![note.to_owned()];
        }
        self
    }

    pub(super) fn hide(mut self, secrets: &Redactor) -> Self {
        self.why = secrets.apply(&self.why);
        for line in &mut self.said {
            *line = secrets.apply(line);
        }
        self
    }

    /// The error a reader sees: `cause` around the reason, then one note for each line.
    pub fn error(self, code: &'static Code, cause: impl FnOnce(&str) -> String) -> Diagnostic {
        Diagnostic {
            notes: self.said,
            ..Diagnostic::error(code, cause(&self.why))
        }
    }
}

/// The secrets `command` was given: those of this process, of its own environment and of the URLs
/// among its arguments.
pub(super) fn secrets(command: &Command) -> Redactor {
    let given = command
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_str()?, value?.to_str()?)));
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    Redactor::from_process_and(given).with_arguments(&args)
}

/// The memory in bytes that `command` was given in `FASTGATE_MEMORY`, if any.
pub(super) fn memory_of(command: &Command) -> Option<u64> {
    command
        .get_envs()
        .find(|(name, _)| *name == "FASTGATE_MEMORY")
        .and_then(|(_, value)| value?.to_str()?.parse().ok())
}

/// Why the resource `name` no longer serves after a kill for memory, what its next start gets, and
/// the key to change.
pub(super) fn killed_with(
    name: &str,
    had: Option<u64>,
    grant: Option<&dyn super::ResourceGrant>,
) -> String {
    let next = had.and_then(|bytes| grant?.record_kill(name, bytes));
    let had_text = had.map_or_else(String::new, |bytes| {
        format!(", with {} for it", fastgate_base::format::bytes(bytes))
    });
    let next_text = match (had, next) {
        (Some(had), Some(next)) if next > had => {
            format!(
                " The next start gets {}.",
                fastgate_base::format::bytes(next)
            )
        }
        (Some(had), Some(_)) => format!(
            " The next start stays at {} (at most a quarter of this machine's memory).",
            fastgate_base::format::bytes(had)
        ),
        _ => String::new(),
    };
    format!(
        "resource `{name}` was {KILLED_FOR_MEMORY}{had_text}.{next_text} Raise `container-memory` \
         under `resources` in ~/.fastgate/fastgate.yaml"
    )
}

/// Why the resource `name` no longer serves after a kill for memory, and the key to change.
pub(super) fn killed(
    name: &str,
    command: &Command,
    grant: Option<&dyn super::ResourceGrant>,
) -> String {
    killed_with(name, memory_of(command), grant)
}

/// The fault for a kill that `said`, what `command` printed, reports. fastgate sees no kill in a
/// service that runs outside its own processes, so the command says it.
pub(super) fn kill(
    name: &str,
    command: &Command,
    said: Vec<String>,
    grant: Option<&dyn super::ResourceGrant>,
) -> Result<Vec<String>> {
    if said.iter().any(|line| killed_for_memory(line)) {
        return Err(ResourceFault::new(killed(name, command, grant), said));
    }
    Ok(said)
}

/// The output of a command that ends before its test starts, in a file without a name. A file never
/// makes the command wait, or notice that nobody reads it, even from a process that outlives it.
pub(super) struct Output(File);

impl Output {
    pub(super) fn within(folder: &Path) -> std::result::Result<(Self, Sink), String> {
        let open = || {
            let file = tempfile::tempfile_in(folder)?;
            Ok::<_, std::io::Error>((file.try_clone()?, file))
        };
        let (kept, file) = open().map_err(|_| "cannot keep a resource command's output")?;
        Ok((Self(kept), Sink::Both(file)))
    }

    /// Whether the command printed nothing, which costs no read.
    pub(super) fn is_empty(&self) -> bool {
        self.0.metadata().is_ok_and(|file| file.len() == 0)
    }

    pub(super) fn last(mut self, hide: &Redactor) -> Vec<String> {
        let mut bytes = Vec::new();
        let mut read = || {
            let length = self.0.metadata()?.len();
            let from = length.saturating_sub(TAIL as u64);
            self.0.seek(SeekFrom::Start(from))?;
            (&self.0).take(TAIL as u64).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(from > 0)
        };
        read().map_or_else(|_| Vec::new(), |cut| last(&bytes, cut, hide))
    }
}

/// The end of a server's output. The server may print for as long as it lives, so nothing but the
/// end is ever held.
pub(super) struct Stream {
    end: mpsc::Receiver<(Vec<u8>, bool)>,
    /// What arrived, because a shared server's end is told to every target that asks.
    kept: OnceCell<(Vec<u8>, bool)>,
}

impl Stream {
    pub(super) fn open() -> std::result::Result<(Self, Sink), String> {
        let (reader, writer) = std::io::pipe().map_err(|_| "cannot keep a server's output")?;
        let (sent, end) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("resource-output".into())
            .spawn(move || {
                let _ = sent.send(end_of(reader));
            })
            .map_err(|_| "cannot read a server's output")?;
        let kept = OnceCell::new();
        Ok((Self { end, kept }, Sink::Piped(writer)))
    }

    /// The last lines of a server that ended.
    pub(super) fn last(&self, hide: &Redactor) -> Vec<String> {
        let arrived = || self.end.recv_timeout(END).unwrap_or_default();
        let (bytes, cut) = self.kept.get_or_init(arrived);
        last(bytes, *cut, hide)
    }
}

/// Reads `stream` to its end and gives its last bytes, and whether others came before them.
fn end_of(mut stream: PipeReader) -> (Vec<u8>, bool) {
    let mut chunk = [0; 8192];
    let mut kept = Vec::new();
    let mut cut = false;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return (kept, cut),
            Ok(read) => kept.extend_from_slice(&chunk[..read]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return (kept, cut),
        }
        // Twice the tail may gather first, so the bytes move once per tail and not once per read.
        if kept.len() > 2 * TAIL {
            kept.drain(..kept.len() - TAIL);
            cut = true;
        }
    }
}

/// The last lines of `bytes` that say something. When `cut` left out what came before them, the
/// first line may start inside a secret that no mask would find, so it is left out too.
pub(super) fn last(bytes: &[u8], cut: bool, hide: &Redactor) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let text = if cut {
        text.split_once('\n').map_or("", |(_, whole)| whole)
    } else {
        &text
    };
    let text = hide.apply(text);
    let mut lines: Vec<String> = text
        .lines()
        .rev()
        // A progress line rewrites itself after each carriage return.
        .map(|line| line.trim_end().rsplit('\r').next().unwrap_or_default())
        .filter(|line| !line.is_empty())
        .take(LINES)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    lines
}

/// The error `t` carries for `why`, without the secrets of the run, and its lines for the log.
pub(super) fn diagnostic(
    req: &Request<'_>,
    t: &In<'_>,
    why: ResourceFault,
) -> (Diagnostic, String) {
    let loaded = req.languages.resources.map(|(loaded, _)| loaded);
    let shown = |name: &'_ String| loaded.map_or(name.clone(), |all| all.shown(name).to_owned());
    let needs = t
        .run
        .resources
        .iter()
        .map(shown)
        .collect::<Vec<_>>()
        .join(", ");
    let error = why.hide(&req.redactor).error(&CANNOT_START, |why| {
        format!("target {} needs resources {needs}: {why}", t.name)
    });
    let mut lines = format!("{error}\n");
    for note in &error.notes {
        lines.push_str(note);
        lines.push('\n');
    }
    (error, lines)
}

/// The answer of a target that never ran, with `why` in its log.
pub(in crate::session) fn blocked(req: &Request<'_>, t: &In<'_>, why: ResourceFault) -> Leaf {
    let (mut error, lines) = diagnostic(req, t, why);
    let log = format!("{}.log", t.name);
    // Nothing of the target ran, so no launcher made its log.
    if let Err(why) = t.dir.replace(&log, lines.as_bytes()) {
        error
            .notes
            .push(format!("the log could not be written: {why}"));
    }
    Leaf::blocked(faulted(t.name, t.dir.path().join(log), error))
}

/// Adds `lines` to the log of a target whose launcher is gone.
pub(super) fn append(log: &Path, lines: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    file.write_all(lines.as_bytes())
}

/// Adds `kills` to `faults`, each once: every case of a target meets the same dead server.
pub(super) fn add_kills(faults: &mut Vec<ResourceFault>, kills: Vec<ResourceFault>) {
    for kill in kills {
        if !faults.iter().any(|known| known.why.contains(&kill.why)) {
            faults.push(kill);
        }
    }
}

impl super::Workers {
    pub(in crate::session) fn close(self, req: &Request<'_>, t: &In<'_>, mut leaf: Leaf) -> Leaf {
        let mut faults = std::mem::take(&mut fastgate_base::sync::lock(&self.retirement).startup);
        if !self.waits.is_empty() {
            // A log that takes no more lines only says less.
            let _ = append(&leaf.report.log, &format!("{}\n", self.waits.join("\n")));
        }
        let ended = self.retire_for_run(req, req.languages.resources.map(|(_, g)| g), leaf.retired);
        if !ended.faults.is_empty() {
            leaf.retired = false;
        }
        faults.extend(ended.faults);
        add_kills(&mut faults, ended.kills);
        // Show the setup cause before the runner's missing-case report.
        for (index, why) in faults.into_iter().enumerate() {
            let (mut error, lines) = diagnostic(req, t, why);
            if let Err(why) = append(&leaf.report.log, &lines) {
                error
                    .notes
                    .push(format!("the log could not be written: {why}"));
            }
            if leaf.report.status == crate::TargetStatus::Failed {
                leaf.report.diagnostics.push(error);
            } else {
                leaf.report.diagnostics.insert(index, error);
            }
            // A red test still disproves a previous pass when cleanup also fails.
            if leaf.report.status != crate::TargetStatus::Failed {
                leaf.report.status = crate::TargetStatus::NotRun;
            }
            leaf.outcome = Outcome::Failed(StopReason::CouldNotRun);
        }
        leaf
    }
}

/// `what`, with what kept the end of a command from being proved.
pub(super) fn unproved<T>(what: &str, exit: std::result::Result<T, Failed>) -> String {
    let why = match exit {
        Ok(_) => return what.to_owned(),
        Err(Failed::Start(why) | Failed::Incomplete(why)) => why,
        Err(Failed::Refused(why) | Failed::NoRoom(why)) => why.cause.clone(),
        Err(Failed::Timeout(limit)) => {
            let limit = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
            format!(
                "it did not start within {}",
                fastgate_base::format::duration(limit)
            )
        }
        Err(Failed::InvalidText) => "its output is no text".to_owned(),
    };
    format!("{what}: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Redactor {
        Redactor::default()
    }

    #[test]
    fn only_the_last_lines_that_say_something_are_kept() {
        let text: String = (0..40).map(|n| format!("line {n}\n\n")).collect();
        let lines = last(text.as_bytes(), false, &none());
        assert_eq!(lines.len(), LINES);
        assert_eq!((&*lines[0], &*lines[14]), ("line 25", "line 39"));
        assert_eq!(last(b"10%\r90%\rdone\r\n", false, &none()), ["done"]);
        assert!(last(b"", false, &none()).is_empty());
    }

    #[test]
    fn a_first_line_cut_inside_a_secret_is_never_shown() {
        let hide = Redactor::from_vars([("API_TOKEN", "abcdef-123456")]);
        assert_eq!(last(b"123456\nleft", true, &hide), ["left"]);
        assert!(last(b"123456", true, &hide).is_empty());
        let shown = last(b"got abcdef-123456", false, &hide);
        assert_eq!(shown, ["got [redacted]"]);
    }

    #[test]
    fn a_long_output_keeps_its_end_from_a_file_and_from_a_pipe() {
        use std::io::Write;
        let text = "0123456789abcde\n".repeat(20_000) + "the end\n";
        let folder = tempfile::tempdir().unwrap();
        let (output, sink) = Output::within(folder.path()).unwrap();
        let Sink::Both(mut file) = sink else {
            panic!("a command's output goes to a file")
        };
        file.write_all(text.as_bytes()).unwrap();
        let (stream, sink) = Stream::open().unwrap();
        let Sink::Piped(mut pipe) = sink else {
            panic!("a server's output goes through a pipe")
        };
        pipe.write_all(text.as_bytes()).unwrap();
        drop(pipe);
        for lines in [output.last(&none()), stream.last(&none())] {
            assert_eq!(lines.len(), LINES);
            assert_eq!((&*lines[0], &*lines[14]), ("0123456789abcde", "the end"));
        }
        let again = stream.last(&none());
        assert_eq!(again.len(), LINES, "each target that asks is told");
    }
}
