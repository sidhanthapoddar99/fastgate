//! What a `wrap`, such as `mise exec --`, makes of the environment of the programs under it. The
//! `wrap` finds that in its own settings, which no key can see: another `PATH`, a compiler, a flag.
//! So a look starts fastgate's own program under the `wrap` once, and that says what it finds there.
//! Every question of the key is then asked in that environment, and what the `wrap` changed counts.
//!
//! The values go from the one fastgate to the other and nowhere else. A `wrap` may write what
//! passes through it to a file, so they travel hidden under a key made for that one start. The key
//! goes over stdin, because everybody on the machine can read the arguments of a program.

use super::tools::{Answers, Told, start_wrap};
use crate::language::ToolQuery;
use crate::process::{Launcher, Opening};
use fastgate_base::env::{ASK_ONLY, LAUNCHER_STRIPPED_NAMES, SLICE_ENV};
use fastgate_base::fs::claimed::Claimed;
use fastgate_base::fs::file::id_following;
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use who::Who;

mod who;

/// The word that makes fastgate's own program say what it finds.
const COMMAND: &str = "__fastgate-inside";
/// Arguments that fastgate's own program gets with it, to say what a `wrap` made of them.
const ARGUMENTS: [&str; 4] = ["--", "two words", "", "*$HOME"];
/// How long the key is that hides an answer.
const KEY: u64 = 36;
/// Stands before the answer, because a `wrap` may print too.
const MARK: &str = "fastgate-inside:";
const BLOCK: usize = 32;

/// Variables that a version manager writes for itself: what it changed, and when. What it changed
/// counts by itself.
const RECORDS: [&str; 6] = [
    "DIRENV_DIFF",
    "DIRENV_WATCHES",
    "UV_RUN_RECURSION_DEPTH",
    "__MISE_DIFF",
    "__MISE_ORIG_PATH",
    "__MISE_SESSION",
];

/// Variables that version managers set to a folder, a release or a flag, beside those that a strict
/// environment keeps. None of them is another one at each start.
const STEADY: [&str; 22] = [
    "BUN_INSTALL",
    "CONDA_DEFAULT_ENV",
    "CONDA_PREFIX",
    "DIRENV_DIR",
    "DIRENV_FILE",
    "DOTNET_CLI_TELEMETRY_OPTOUT",
    "DOTNET_ROOT",
    "GEM_HOME",
    "GEM_PATH",
    "GOBIN",
    "GOPATH",
    "GOROOT",
    "JAVA_HOME",
    "MISE_ENV",
    "MISE_SHELL",
    "NODE_PATH",
    "PYTHONHOME",
    "PYTHONPATH",
    "UV",
    "VIRTUAL_ENV",
    "VIRTUAL_ENV_PROMPT",
    "VOLTA_HOME",
];

/// The name of the fact that a key holds of what a `wrap` changes.
pub(super) const FACT: &str = fastgate_cache::ordinary::WRAP_FACT;

type Env = BTreeMap<String, String>;
/// Each variable that a `wrap` changed, with its value, or `None` for one that it took away.
type Changed = BTreeMap<String, Option<String>>;

/// The environment something starts with, and the part of it that names a question.
#[derive(Clone)]
pub(super) struct Launch {
    pub(super) effective: Vec<(OsString, OsString)>,
    pub(super) env: Env,
}

/// What a `wrap` changes for the programs under it. No message can show it, because a value can be a
/// credential.
#[derive(Default)]
pub(super) struct Inside {
    changed: Changed,
    /// Those that get another value at each start. They count by their name alone.
    moved: BTreeSet<String>,
    around: Around,
}

/// What a `wrap` changes besides variables. It counts as it is.
#[derive(Default, PartialEq, Eq, Serialize)]
struct Around {
    /// The umask of the programs, when it is not that of the run.
    umask: Option<String>,
    /// What became of [`ARGUMENTS`], when it is something else.
    arguments: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct Said {
    /// `None` when a value or a name is not text.
    env: Option<Env>,
    cwd: PathBuf,
    place: String,
    who: Who,
    /// The arguments that arrived, without [`COMMAND`].
    arguments: Vec<String>,
}

/// Says what this process finds, when it was started for that. The command-line program asks first.
pub fn answer() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    // Only as the first word, because another command may name it, such as a search for it.
    (words.next()? == COMMAND).then(|| say(&words.collect::<Vec<_>>()))
}

/// Says it under the key on stdin. A start without a key asks nothing, and gets no answer.
fn say(arguments: &[OsString]) -> ExitCode {
    let mut key = String::new();
    let stdin = std::io::stdin().lock().take(KEY).read_to_string(&mut key);
    if stdin.is_err() || key.len() as u64 != KEY {
        return ExitCode::SUCCESS;
    }
    let text = |(name, value): (OsString, OsString)| {
        Some((name.into_string().ok()?, value.into_string().ok()?))
    };
    let Ok(cwd) = std::env::current_dir() else {
        return ExitCode::FAILURE;
    };
    let said = Said {
        env: std::env::vars_os().map(text).collect(),
        place: place(&cwd),
        cwd,
        who: Who::now(),
        arguments: (arguments.iter())
            .map(|word| word.to_string_lossy().into_owned())
            .collect(),
    };
    let Ok(said) = serde_json::to_vec(&said) else {
        return ExitCode::FAILURE;
    };
    let wrote = writeln!(std::io::stdout().lock(), "\n{MARK}{}", hidden(&key, said));
    match wrote {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Which files a process sees: this boot of this machine, its own view of the mounts, and its root.
/// A container and another machine differ in one of them.
fn place(cwd: &Path) -> String {
    let mounts = std::fs::read_link("/proc/self/ns/mnt").ok();
    let root = cwd
        .ancestors()
        .last()
        .and_then(|top| id_following(top).ok());
    let boot = fastgate_base::process::boot_id().ok();
    format!("{boot:?} {mounts:?} {root:?}")
}

/// The bytes that hide block `at` of an answer.
fn cover(key: &str, at: usize) -> [u8; BLOCK] {
    let mut hash = Sha256::new_with_prefix(key.as_bytes());
    hash.update((at as u64).to_le_bytes());
    hash.finalize().into()
}

/// `text`, which is JSON and so may end in spaces, hidden under `key`.
fn hidden(key: &str, mut text: Vec<u8>) -> String {
    text.resize(text.len().next_multiple_of(BLOCK), b' ');
    for (at, block) in text.chunks_mut(BLOCK).enumerate() {
        let cover = cover(key, at);
        block
            .iter_mut()
            .zip(cover)
            .for_each(|(byte, by)| *byte ^= by);
    }
    fastgate_base::hex::encode(text)
}

/// The answer among all that the `wrap` printed.
fn read(key: &str, printed: &str) -> Option<Said> {
    let hidden = printed
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(MARK))?;
    let mut text = Vec::with_capacity(hidden.len() / 2);
    for (at, block) in hidden.trim_end().as_bytes().chunks(2 * BLOCK).enumerate() {
        let block = fastgate_base::hex::decode32(std::str::from_utf8(block).ok()?)?;
        let cover = cover(key, at);
        text.extend(block.iter().zip(cover).map(|(byte, by)| byte ^ by));
    }
    serde_json::from_slice(&text).ok()
}

/// The words that start fastgate's own program for the question.
#[cfg(not(test))]
fn own_program() -> Option<Vec<String>> {
    let own = fastgate_base::own_program::startable().ok()?;
    Some(vec![
        own.into_os_string().into_string().ok()?,
        COMMAND.into(),
    ])
}

/// A test program is no fastgate, so one of its tests answers.
#[cfg(test)]
fn own_program() -> Option<Vec<String>> {
    let own = std::env::current_exe().ok()?.into_os_string();
    let words = ["--exact", "--nocapture", tests::ANSWERS];
    let own = own.into_string().ok();
    Some(own.into_iter().chain(words.map(str::to_owned)).collect())
}

/// The command that asks, from `cwd`, when it gets a key.
fn question(wrap: &[String], cwd: &Path) -> Option<ToolQuery> {
    let (program, before) = wrap.split_first()?;
    let own = own_program()?;
    let args = before.iter().chain(&own).cloned();
    let args = args.chain(ARGUMENTS.map(str::to_owned));
    Some(ToolQuery::new(program, args, cwd))
}

/// What `said` differs in from `given`, the variables that the `wrap` was started with. A variable
/// that a shell or a version manager writes for itself is no difference.
fn difference(given: &Env, said: Env) -> Changed {
    let own = |name: &str| {
        name == "_" || LAUNCHER_STRIPPED_NAMES.contains(&name) || RECORDS.contains(&name)
    };
    let gone = given.keys().filter(|name| !said.contains_key(*name));
    let mut changed: Changed = gone.map(|name| (name.clone(), None)).collect();
    let set = said.into_iter().map(|(name, value)| (name, Some(value)));
    changed.extend(set.filter(|(name, value)| given.get(name) != value.as_ref()));
    changed.retain(|name, _| !own(name));
    changed
}

impl Inside {
    pub(super) fn moved(&self) -> &BTreeSet<String> {
        &self.moved
    }

    /// Whether a program under the `wrap` gets its arguments as they are.
    pub(super) fn keeps_arguments(&self) -> bool {
        self.around.arguments.is_none()
    }

    /// How something starts under the `wrap` that starts as `launch` outside it.
    pub(super) fn launch(&self, mut launch: Launch) -> Launch {
        let changed = |name: &OsString| {
            let name = name.to_str();
            name.is_some_and(|name| self.changed.contains_key(name))
        };
        launch.effective.retain(|(name, _)| !changed(name));
        for (name, value) in &self.changed {
            let Some(value) = value else {
                launch.env.remove(name);
                continue;
            };
            launch.env.insert(name.clone(), value.clone());
            launch.effective.push((name.into(), value.into()));
        }
        launch
    }

    /// What a key holds of the changes, or `None` when there are none: one digest of them all, which
    /// the store's own secret covers, because a short value could be guessed from a digest of its
    /// own. A path of the checkout at `root` counts alike in every worktree.
    pub(super) fn digest(&self, keys: &CaseKeys, root: &Path) -> Option<String> {
        let nothing = self.changed.is_empty() && self.moved.is_empty();
        if nothing && self.around == Around::default() {
            return None;
        }
        let steady = self.changed.iter();
        let steady = steady.filter(|(name, _)| !self.moved.contains(*name));
        let value = |value: &String| fastgate_cache::ordinary::text_digest(value, root);
        let steady: Vec<_> = steady
            .map(|(name, set)| {
                let digest = set.as_ref().map(|text| {
                    if name == "PATH" {
                        let search = fastgate_base::search_path::for_key(root, text.as_ref());
                        return value(&search.into_string().expect("PATH was text"));
                    }
                    value(text)
                });
                (name, digest)
            })
            .collect();
        let all = serde_json::to_vec(&(steady, &self.moved, &self.around));
        let all = all.expect("all of it is text");
        let all: [u8; 32] = Sha256::digest(all).into();
        Some(fastgate_base::hex::encode(keys.for_result(&all)))
    }
}

/// Who says what changes for the programs under a `wrap`.
#[derive(Clone, Copy)]
pub(super) enum Says<'a> {
    /// Fastgate's own program, which the `wrap` starts.
    Itself,
    /// Mise, whose shims stand around a tool as a `wrap` does. The words are then the question that has
    /// its variables for an answer. It leaves out those that it takes away, which these are.
    Mise(&'a BTreeSet<String>),
}

/// What a look asks under one `wrap`.
pub(super) struct Under<'a> {
    pub(super) wrap: &'a [String],
    pub(super) says: Says<'a>,
    pub(super) cwd: &'a Path,
    pub(super) launch: &'a Launch,
    /// Whether the variable is one whose value stays from start to start, as the project's language
    /// or its settings name it.
    pub(super) steady: &'a (dyn Fn(&str) -> bool + Sync),
}

/// Why nobody can tell what a `wrap` changes.
struct Refused {
    why: String,
    /// What a user can do for the passes.
    then: &'static str,
    /// Whether the time ran out, so another start would only wait as long again.
    late: bool,
}

impl From<(String, &'static str)> for Refused {
    fn from((why, then): (String, &'static str)) -> Self {
        let late = false;
        Self { why, then, late }
    }
}

impl Under<'_> {
    /// Names the `wrap` in a message by its first word, because another one can hold a secret.
    fn named(&self) -> String {
        let first = self.wrap.first().map_or("", String::as_str);
        match self.says {
            Says::Itself => format!("the `wrap` that starts `{first}`"),
            Says::Mise(_) => format!("`{}`", self.wrap.join(" ")),
        }
    }

    /// The command that installs what is missing as the target's own start under the `wrap` does.
    pub(super) fn plain_start(&self) -> Option<(ToolQuery, String)> {
        question(self.wrap, self.cwd).map(|query| (query, self.named()))
    }

    /// Why fastgate's own program said nothing under the `wrap`, or nothing in time when it is `late`.
    fn silent(&self, late: bool) -> Refused {
        let answered = if late { "answer in time" } else { "answer" };
        let named = self.named();
        let (why, then) = match self.says {
            Says::Itself => (
                format!("fastgate's own program did not {answered} under {named}"),
                "Start `cat` under this `wrap` by hand to see whether it starts and gets its input.",
            ),
            Says::Mise(_) => (
                format!("{named} did not {answered}"),
                "Start it by hand in the target's folder to see why.",
            ),
        };
        Refused { why, then, late }
    }

    /// Tells what follows from `no`, and gives its reason.
    fn tells(&self, no: Refused, answers: &Answers) -> String {
        let then = no.then;
        let waits = if no.late {
            ", and each run waits for it"
        } else {
            ""
        };
        let what = match self.says {
            Says::Itself => "nothing that starts under it keeps a pass",
            Says::Mise(_) => "no target that starts a tool through mise's shims keeps a pass",
        };
        let then = format!(", so {what}{waits}. {then}");
        answers.tell(&no.why, Told::to_do(then));
        no.why
    }

    /// The reason that stands for the answer to `question`, this one, when the run waited for it in
    /// vain and does not ask again.
    pub(super) fn too_late(&self, answers: &Answers, question: &str) -> Option<String> {
        let no = self.silent(true);
        answers.waits().in_vain(question, &no.why)?;
        Some(self.tells(no, answers))
    }

    /// What fastgate's own program says under the `wrap`, when it runs there as this run does.
    fn said(&self, limit: Duration) -> Result<Said, Refused> {
        let named = self.named();
        let silent = || self.silent(false);
        let query = question(self.wrap, self.cwd).ok_or_else(silent)?;
        let key = fastgate_base::random::uuid().map_err(|_| silent())?;
        let printed = start_wrap(&query, &self.launch.env, (&key, limit));
        let printed = printed.map_err(|why| self.silent(why.kind() == ErrorKind::TimedOut))?;
        let said = read(&key, &printed.ok_or_else(silent)?).ok_or_else(silent)?;
        if said.place != place(self.cwd) {
            let then =
                "To keep passes, start fastgate itself where the `wrap` leads, without the `wrap`.";
            let why = format!("{named} leads to other files than this run reads");
            return Err((why, then).into());
        }
        let outside = Who::now();
        if !said.who.may_the_same_as(&outside) {
            let then = "To keep passes, start fastgate itself that way, without the `wrap`.";
            let why = format!(
                "{named} starts its programs as another user or group, or apart from the network, \
                 the users or the processes of this run"
            );
            return Err((why, then).into());
        }
        let own = fastgate_base::path::canonical(self.cwd).ok();
        if own != fastgate_base::path::canonical(&said.cwd).ok() {
            let then = "To keep passes, name that folder with `root` instead.";
            let why = format!("{named} starts its programs in another folder than its own `root`");
            return Err((why, then).into());
        }
        Ok(said)
    }

    /// What mise says that it sets for a tool behind its shims, less what it takes away.
    fn mise_says(&self, removed: &BTreeSet<String>, limit: Duration) -> Result<Changed, Refused> {
        let silent = || self.silent(false);
        let (program, args) = self.wrap.split_first().ok_or_else(silent)?;
        let query = ToolQuery::new(program, args.iter().cloned(), self.cwd);
        let given = &self.launch.env;
        let printed = start_wrap(&query, given, ("", limit));
        let printed = printed.map_err(|why| self.silent(why.kind() == ErrorKind::TimedOut))?;
        let set: Option<Env> = printed.and_then(|set| serde_json::from_str(&set).ok());
        let mut said = given.clone();
        said.retain(|name, _| !removed.contains(name));
        said.extend(set.ok_or_else(silent)?);
        Ok(difference(given, said))
    }

    /// Asks once.
    fn ask(&self, answers: &Answers) -> Result<(Changed, Around), String> {
        let began = Instant::now();
        let refused = |no: Refused| {
            if no.late {
                answers.waited_for(self, &no.why, began);
            }
            self.tells(no, answers)
        };
        if let Says::Mise(removed) = self.says {
            let changed = self.mise_says(removed, answers.limit);
            return Ok((changed.map_err(refused)?, Around::default()));
        }
        let said = self.said(answers.limit).map_err(refused)?;
        let Some(env) = said.env else {
            let then = "To keep passes, let it set only text.";
            let why = format!("{} sets a variable that is not text", self.named());
            return Err(refused((why, then).into()));
        };
        let mut given = self.launch.env.clone();
        let asks = ASK_ONLY.map(|(name, value)| (name.into(), value.into()));
        given.extend(asks);
        let around = Around {
            umask: said.who.own_umask(&Who::now()),
            arguments: (said.arguments != ARGUMENTS).then_some(said.arguments),
        };
        Ok((difference(&given, env), around))
    }

    /// What the `wrap` changes. When it changes a variable that nobody knows, it is asked twice, and
    /// what is another value then moves at each start. `moved` has the answer of an earlier look.
    pub(super) fn look(
        &self,
        answers: &Answers,
        moved: Option<BTreeSet<String>>,
    ) -> Result<(Inside, bool), String> {
        let (changed, around) = self.ask(answers)?;
        if let Some(moved) = moved {
            return Ok((
                Inside {
                    changed,
                    moved,
                    around,
                },
                false,
            ));
        }
        let known = |name: &String| {
            STEADY.contains(&name.as_str())
                || fastgate_base::env::is_strict_tool_name(name)
                || (self.steady)(name)
        };
        if changed.keys().all(known) {
            let moved = BTreeSet::new();
            return Ok((
                Inside {
                    changed,
                    moved,
                    around,
                },
                false,
            ));
        }
        let (again, _) = self.ask(answers)?;
        let names = changed.keys().chain(again.keys());
        let moved = names.filter(|name| changed.get(*name) != again.get(*name));
        let moved = moved.cloned().collect();
        Ok((
            Inside {
                changed,
                moved,
                around,
            },
            true,
        ))
    }
}

/// Whether fastgate's own program starts under a target's `wrap`: on the files of this run, as the
/// same user and with the arguments it is given.
pub struct LeadsBack<'a> {
    known: Option<bool>,
    asks: Option<Asks<'a>>,
}

/// The question of [`LeadsBack`] that no look asked.
struct Asks<'a> {
    /// The variables that the target sets itself.
    own: &'a Env,
    /// The folder that all of the run share. A file there has the answer, so another target of the
    /// run with the same `wrap`, folder and variables starts nothing.
    folder: &'a Claimed,
    digest: Names<'a>,
}

/// Names a text with a secret, or `None` when there is none.
type Names<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

/// How long the `wrap` may take to answer for a build, which waits meanwhile.
const SOON: Duration = Duration::from_secs(5);
const YES: &[u8] = b"1";
const NO: &[u8] = b"0";

impl<'a> LeadsBack<'a> {
    /// For a target with no `wrap`, or whose look had to tell for its key.
    pub(crate) fn known(leads: bool) -> Self {
        Self {
            known: Some(leads),
            asks: None,
        }
    }

    /// For a target that no look asked, and that sets the variables `own` itself. `digest` names a
    /// question with the store's secret, because a variable can be a credential.
    pub(crate) fn unknown(own: &'a Env, (folder, digest): (&'a Claimed, Names<'a>)) -> Self {
        Self {
            known: None,
            asks: Some(Asks {
                own,
                folder,
                digest,
            }),
        }
    }

    /// The answer, when nothing has to start for it.
    pub fn told(&self) -> Option<bool> {
        self.known
    }

    /// The answer for a build of `launcher` with the variables `extra` and with `opening`. The `wrap`
    /// starts once for it, as it starts for that build, when no other target of the run asked.
    pub fn ask(&self, launcher: &Launcher, extra: &[(String, String)], opening: &Opening) -> bool {
        let asks = || {
            let asks = self.asks.as_ref()?;
            let env = launcher.whole_build_env(extra, opening)?;
            Some(asks.answer(launcher.wrap(), env))
        };
        // Without an answer the build keeps the jobs that it starts with.
        self.known.or_else(asks).unwrap_or(false)
    }
}

impl Asks<'_> {
    fn answer(&self, (wrap, cwd): (&[String], &Path), env: Env) -> bool {
        let effective = super::key::effective_environment(&env, self.own);
        let mut text = Some(format!("{COMMAND} {wrap:?} {cwd:?}"));
        // Each target has a slice of its own.
        for (name, value) in effective.iter().filter(|(name, _)| name != SLICE_ENV) {
            let set = name.to_str().zip(value.to_str());
            text = text.zip(set).map(|(text, set)| format!("{text} {set:?}"));
        }
        let name = text.and_then(|text| (self.digest)(&text));
        let name = name.map(|name| format!("wrap-{name}"));
        let before = name.as_ref().map(|name| self.folder.read_bounded(name, 1));
        if let Some(Ok(Some(told))) = before {
            return told == YES;
        }
        let under = Under {
            wrap,
            says: Says::Itself,
            cwd,
            launch: &Launch { effective, env },
            steady: &|_| true,
        };
        let said = under.said(SOON);
        let leads = said.is_ok_and(|said| said.arguments == ARGUMENTS);
        if let Some(name) = name {
            // Without the file, another target asks for itself.
            let _ = self.folder.write_once(&name, if leads { YES } else { NO });
        }
        leads
    }
}

#[cfg(test)]
mod tests;
