//! The tools that did not answer a question for a key. On a new machine a version manager installs a
//! tool when somebody starts it, and a question that only asks must not make it do so. Then no key
//! names the tool, no pass is stored, and the next run runs everything again. So before its first
//! command, a run starts such a tool once, as its targets would a moment later, and looks at
//! everything anew. Whatever it tests, it tests with the tool that the key names. Only the question
//! for a version is asked that way, because its start does nothing else, or fastgate's own question
//! under the target's `wrap`. A question that still has no answer is told with what its tool said.

use super::super::inside::Under;
use super::{Answers, LATE, NO_ANSWER, command, mise, shared};
use crate::language::{ToolQuery, ToolStart};
use crate::process::redact::Redactor;
use fastgate_base::fs::flock::{FileLock, open_private_lock};
use fastgate_base::secret::without_userinfo;
use fastgate_base::shell::quote;
use fastgate_exec::process::owned;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a tool may take to install itself. A toolchain is a few hundred megabytes.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// The file beside the tools of fastgate's home whose lock is the turn of the one run that starts
/// such a tool.
const TURN: &str = "installs.lock";
/// A wait for such a start that is shorter is not told.
const UNTOLD: Duration = Duration::from_secs(1);

/// The words of a question that does nothing but print a version.
const VERSIONS: [&str; 5] = ["--version", "-V", "-v", "-vV", "version"];

/// A question to ask once more.
struct Question {
    query: ToolQuery,
    env: BTreeMap<String, String>,
    /// What a message calls the start.
    named: String,
    /// Whether a message may hold what it says. A `wrap` may say a value that it sets, which nobody
    /// knows as one.
    quoted: bool,
    /// The reason that stands for the answer now.
    why: String,
    /// How long it may take: the outer limit of each process that its target starts.
    limit: Duration,
}

#[derive(Default)]
pub(super) struct Unanswered {
    /// The questions to ask once more, by their digest.
    open: Mutex<BTreeMap<String, Question>>,
    /// The digests of those that were asked once more, here or in the coordinator of this run.
    started: BTreeSet<String>,
    /// What to tell of each reason that stands for an answer.
    told: Mutex<BTreeMap<String, Told>>,
    /// The file whose lock lets one process at a time start such a tool on this machine.
    turn: Option<PathBuf>,
}

/// What a message adds to the reason that a question has no answer.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Told {
    /// What follows from it, and what to do.
    then: String,
    /// The first words of what the tool said instead.
    said: String,
    /// The command that repairs it, when one does.
    pub(in crate::verdict_cache) next: Option<String>,
}

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.then)?;
        match self.said.is_empty() {
            true => Ok(()),
            false => write!(f, " It said: {}", self.said),
        }
    }
}

impl Told {
    /// Of a tool that did not answer for the reason `why`, and `said` this instead.
    pub(super) fn by_a_tool(why: &str, said: String) -> Self {
        let then = match why.ends_with(LATE) {
            true => ", and each run waits for it. Start it by hand to see what it waits for.",
            false => ".",
        };
        let then = format!(", so no pass that depends on this tool is stored{then}");
        let next = None;
        Self { then, said, next }
    }

    /// Of a tool that did not answer for the reason `why` in the environment `env`, and wrote `said`.
    pub(super) fn of(why: &str, said: &Said, env: &BTreeMap<String, String>) -> Self {
        let Some(file) = said.untrusted() else {
            return Self::by_a_tool(why, said.words(env));
        };
        // Mise writes the home folder as `~`, which no shell reads in quotes.
        let file = match (file.strip_prefix("~/"), env.get("HOME")) {
            (Some(rest), Some(home)) => format!("{home}/{rest}"),
            _ => file,
        };
        let shown = masked(env)(&file);
        // Nobody can start a command with a mask in it.
        let known = shown == file && Path::new(&file).is_file();
        let next = known.then(|| format!("mise trust {}", quote(&file)));
        let command = next.as_deref().unwrap_or("mise trust");
        let then = format!(
            ", because mise does not trust `{shown}`, so no pass that depends on this tool is \
             stored. Read that file, because mise runs the commands in a file it trusts, and then \
             run `{command}`."
        );
        let said = String::new();
        Self { then, said, next }
    }

    /// A message that says only what to do.
    pub(in crate::verdict_cache) fn to_do(then: String) -> Self {
        let (said, next) = (String::new(), None);
        Self { then, said, next }
    }
}

impl Unanswered {
    /// Takes over the digests of the questions that the coordinator asked once more.
    pub(super) fn started_before(&mut self, digests: &mut Vec<String>) {
        self.started.extend(digests.drain(..));
    }

    /// The digests of the questions that were asked once more.
    pub(super) fn started(&self) -> Vec<String> {
        self.started.iter().cloned().collect()
    }

    /// Keeps what a message adds to the reason `why`. A stop of the run ends each question, which
    /// says nothing about the tool.
    pub(super) fn tell(&self, why: &str, told: Told) {
        if fastgate_base::stop::asked() {
            return;
        }
        let mut all = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        all.insert(why.to_owned(), told);
    }
}

/// What a tool wrote to stderr: a version manager names the fault there, and how to repair it. It
/// can hold a credential, so only [`Self::words`] and [`Told::of`] show any of it.
#[derive(Default)]
pub(super) struct Said(Vec<u8>);

impl Said {
    const MOST: u64 = 64 << 10;

    pub(super) fn read(mut stderr: &File) -> Self {
        let mut bytes = Vec::new();
        let read = stderr
            .seek(SeekFrom::Start(0))
            .and_then(|_| stderr.take(Self::MOST).read_to_end(&mut bytes));
        if read.is_err() {
            return Self::default();
        }
        // Half a credential at the end would not be known as one.
        if bytes.len() as u64 == Self::MOST {
            let whole = bytes.iter().rposition(|&byte| byte == b'\n');
            bytes.truncate(whole.unwrap_or_default());
        }
        Self(bytes)
    }

    /// Whether a line of it starts with `words`.
    pub(super) fn has(&self, words: &str) -> bool {
        let mut lines = self.0.split(|&byte| byte == b'\n');
        lines.any(|line| line.starts_with(words.as_bytes()))
    }

    /// The config file that mise does not trust, when that is why it did nothing.
    fn untrusted(&self) -> Option<String> {
        let mut lines = self.0.split(|&byte| byte == b'\n');
        lines.find_map(mise::untrusted)
    }

    /// Only what names such a file, for a tool that may quote what a secret file holds.
    pub(super) fn only_untrusted(mut self) -> Self {
        let lines = self.0.split_inclusive(|&byte| byte == b'\n');
        let lines = lines.filter(|line| mise::untrusted(line).is_some());
        self.0 = lines.collect::<Vec<_>>().concat();
        self
    }

    /// The first words, with every credential masked before anything is cut.
    pub(super) fn words(&self, env: &BTreeMap<String, String>) -> String {
        const LINES: usize = 3;
        const MOST: usize = 300;
        let masked = masked(env);
        // A colour in the middle of a credential hides it, so the text is masked with and without.
        let text = masked(&String::from_utf8_lossy(&self.0));
        let mut plain = String::with_capacity(text.len());
        for line in text.lines() {
            fastgate_base::plain::line(line, &mut plain);
            plain.push('\n');
        }
        let text = masked(&plain);
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let words = lines.take(LINES).collect::<Vec<_>>().join(" ");
        words.chars().take(MOST).collect()
    }
}

/// Masks each secret of `env` and of this process, and what stands before the host of a URL.
fn masked(env: &BTreeMap<String, String>) -> impl Fn(&str) -> String {
    let known = env.iter().map(|(name, value)| (name.as_str(), &value[..]));
    let known = Redactor::from_process_and(known);
    move |text| known.apply(&without_userinfo(&known.apply(text)))
}

/// Tells once what a run waits for, when it waits for longer than a moment.
struct Wait<'a> {
    since: Instant,
    told: bool,
    tell: &'a dyn Fn(String),
}

impl<'a> Wait<'a> {
    fn new(tell: &'a dyn Fn(String)) -> Self {
        Self {
            since: Instant::now(),
            told: false,
            tell,
        }
    }

    fn turn(&mut self, why: impl FnOnce() -> String) {
        if !self.told && self.since.elapsed() >= UNTOLD {
            self.told = true;
            (self.tell)(why());
        }
    }
}

impl Answers {
    /// Lets one process at a time start a missing tool among all that use the same `folder` for it.
    pub(in crate::verdict_cache) fn take_turns_in(&mut self, folder: &Path) {
        self.unanswered.turn = Some(folder.join(TURN));
    }

    /// Notes a question in the environment `env`, named by its part `effective`, that its tool did
    /// not answer, when the target's own start of the tool, `start`, can install it. Each process of
    /// the target may take `limit`.
    pub(in crate::verdict_cache) fn note_unanswered(
        &self,
        query: &ToolQuery,
        (effective, env): (&[(OsString, OsString)], &BTreeMap<String, String>),
        (start, limit): (&ToolStart, Duration),
        answer: &Result<String, String>,
    ) {
        let Err(why) = answer else { return };
        if start.installs && asks_a_version(query) && why.ends_with(NO_ANSWER) {
            let question = Question {
                query: query.clone(),
                env: env.clone(),
                named: format!("`{} {}`", query.program, query.args[0]),
                quoted: true,
                why: why.clone(),
                limit,
            };
            self.note(shared::key_digest(&self.keys, query, effective), question);
        }
    }

    /// As [`Self::note_unanswered`], for a tool that starts under the `wrap` of `under`. The `wrap`
    /// installs it, and the variables it sets may not lead to the tool before. A tool that ran and did
    /// not end in time is there, so nothing starts it again.
    pub(in crate::verdict_cache) fn note_unanswered_under(
        &self,
        query: &ToolQuery,
        under: &Under<'_>,
        (start, limit): (&ToolStart, Duration),
        answer: &Result<String, String>,
    ) {
        if let Err(why) = answer
            && !why.ends_with(LATE)
            && start.installs
            && asks_a_version(query)
            && let Some((query, named)) = under.plain_start()
        {
            let question = Question {
                query,
                env: under.launch.env.clone(),
                named,
                quoted: false,
                why: why.clone(),
                limit,
            };
            self.note(self.digest_under(under), question);
        }
    }

    fn note(&self, digest: String, question: Question) {
        let mut open = (self.unanswered.open.lock()).unwrap_or_else(PoisonError::into_inner);
        open.insert(digest, question);
    }

    /// Keeps what a message adds to the reason `why`.
    pub(in crate::verdict_cache) fn tell(&self, why: &str, told: Told) {
        self.unanswered.tell(why, told);
    }

    /// Has a run tell of `why`, which says itself what to do, unless it names a question that has no
    /// answer, because the message on that holds what the tool said.
    pub(in crate::verdict_cache) fn tell_if_untold(&self, why: &str) {
        if self.said_instead(why).is_none() {
            self.tell(why, Told::to_do(String::new()));
        }
    }

    /// The rest of the message on a target that has no key for the reason `why`, which names a question
    /// that has no answer.
    pub(in crate::verdict_cache) fn said_instead(&self, why: &str) -> Option<Told> {
        let told = self.unanswered.told.lock();
        let told = told.unwrap_or_else(PoisonError::into_inner);
        let (_, told) = told.iter().find(|(known, _)| why.contains(&known[..]))?;
        Some(told.clone())
    }

    /// Asks what no tool answered once more, as the targets of a run start their tools, so a version
    /// manager installs what is missing. Says whether a tool answered now. Then every question is
    /// open again. `tell` gets what a long wait is for.
    pub(in crate::verdict_cache) fn install_missing(&mut self, tell: &dyn Fn(String)) -> bool {
        let open = self.unanswered.open.get_mut();
        let open = std::mem::take(open.unwrap_or_else(PoisonError::into_inner));
        let mut answered = false;
        // One after the other, because two would install the same tool.
        for (digest, question) in open {
            if self.unanswered.started.insert(digest) {
                answered |= self.starts(question, tell);
            }
        }
        if answered {
            let records = self.recorded.is_some();
            self.reset();
            // What a version manager said before it installed the tool is not so any more.
            self.manager_checks = Mutex::default();
            self.unshareable_probe = AtomicBool::new(false);
            if records {
                self.record_shared();
            }
        }
        answered
    }

    /// Whether the tool of `question` started now and ended well, within the time of its target and
    /// in this process's turn. A stop of the run ends the tool too.
    fn starts(&self, question: Question, tell: &dyn Fn(String)) -> bool {
        let _timer = fastgate_base::trace::span("cache_install_tool");
        let end = Instant::now() + LIMIT.min(question.limit);
        let turn = match &self.unanswered.turn {
            None => None,
            Some(path) => match turn(path, end, &mut Wait::new(tell)) {
                Some(turn) => Some(turn),
                None => return false,
            },
        };
        let stderr = tempfile::tempfile().ok();
        let mut command = command(&question.query, &question.env, stderr.as_ref());
        command.stdout(Stdio::null());
        let mut wait = Wait::new(tell);
        let why = || {
            format!(
                "{} is started once, because that may install a tool",
                question.named
            )
        };
        let ended = owned::aside(&mut command, end, || wait.turn(why));
        drop(turn);
        if matches!(ended, Ok(Some(status)) if status.success()) {
            return true;
        }
        let said = stderr.as_ref().map(Said::read).unwrap_or_default();
        if question.quoted && !said.words(&question.env).is_empty() {
            self.tell(&question.why, Told::of(&question.why, &said, &question.env));
        }
        false
    }
}

fn asks_a_version(query: &ToolQuery) -> bool {
    matches!(&query.args[..], [only] if VERSIONS.contains(&only.as_str()))
}

/// The turn of this process among all that start a missing tool, or `None` when it did not come
/// before `end` or cannot be told.
fn turn(path: &Path, end: Instant, wait: &mut Wait<'_>) -> Option<FileLock> {
    let file = open_private_lock(path, "the lock of tool installs is not a plain file").ok()?;
    let wait = std::cell::RefCell::new(wait);
    let check = || {
        if fastgate_base::stop::asked() {
            owned::hold_if_stopping();
            return Err(());
        }
        let other = || "another run starts one, which may install it".to_owned();
        wait.borrow_mut().turn(other);
        Ok(())
    };
    FileLock::exclusive_until(file, end, check, drop).ok()
}

#[cfg(all(test, unix))]
mod tests;
