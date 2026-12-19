//! The words that a target's commands reach: their own, and those of the scripts and recipes they
//! name. Only files that Git lists are read, each once, and nothing is started. What cannot be
//! followed counts as a mention of Git, because then nobody knows what it asks.

mod argv;
mod follow;
mod javascript;
mod judge;
mod shell;
mod source;
pub(super) use source::Sources;
mod recipes;

use super::self_selecting::base;
use fastgate_base::env::{DB_CONTROL_SOCKET_ENV, DB_RUN_FILE_ENV, DB_WORKER_URLS_ENV};
use fastgate_cache::Unkeyable;
use fastgate_cache::files::Files;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// The variables that lead a command to the database session that it runs in.
pub(super) const SESSION_NAMES: [&str; 3] =
    [DB_RUN_FILE_ENV, DB_CONTROL_SOCKET_ENV, DB_WORKER_URLS_ENV];

/// How many scripts may lie between a command and a word.
const DEEPEST: u8 = 4;

/// Programs whose state is in no file of the checkout, beside those that start containers.
const ELSEWHERE: [&str; 3] = ["kubectl", "scp", "ssh"];

/// What `fastgate db` does with a session and its copies.
const SESSION: [&str; 3] = ["copy", "drop", "session"];

/// Words that ask Git for the name of the branch, which two checkouts of one commit differ in.
const BRANCH: [&str; 4] = ["--abbrev-ref", "--show-current", "branch", "symbolic-ref"];

/// What the words say about a target.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    pub(super) words: BTreeSet<String>,
    /// A command may ask Git something, so the state of the repository is an input.
    pub(super) git: bool,
    pub(super) computed: BTreeSet<String>,
    /// A literal script was listed, but outside the original content scope.
    pub(super) omitted: bool,
    /// The container engines that a command starts, when the target names its images.
    pub(super) engines: BTreeSet<&'static str>,
}

#[derive(Default)]
struct Commands {
    calls: Vec<Call>,
    possible: Vec<String>,
    data: Vec<String>,
    settings: Vec<String>,
    computed: BTreeSet<usize>,
    unknown: bool,
}

struct Call {
    words: Vec<String>,
    cwd: Option<String>,
}
impl From<Vec<String>> for Call {
    fn from(words: Vec<String>) -> Self {
        Self { words, cwd: None }
    }
}

impl Commands {
    fn append(&mut self, other: Self) {
        self.calls.extend(other.calls);
        self.possible.extend(other.possible);
        self.data.extend(other.data);
        self.settings.extend(other.settings);
        self.computed.extend(other.computed);
        self.unknown |= other.unknown;
    }
}

/// A command with its arguments still separate.
#[derive(Clone)]
struct Line {
    words: Vec<String>,
    settings: Vec<String>,
    opaque: bool,
    inputs_only: bool,
    /// Where its relative paths may begin, relative to the checkout's top.
    folders: Vec<PathBuf>,
    depth: u8,
    /// The file that holds it. `None` for the config's own words.
    from: Option<String>,
    task: Option<String>,
    /// The words run whenever the target does, as a script may hold some that never do.
    certain: bool,
}

impl Line {
    fn caller(&self) -> Option<String> {
        let path = self.from.as_ref()?;
        Some(match &self.task {
            Some(name) => format!("{path}#{name}"),
            None => path.clone(),
        })
    }
}

/// Syntax is shared by file, but a relative child can be a different
/// program for every working directory and engine environment.
#[derive(Ord, PartialOrd, Eq, PartialEq)]
struct Visit {
    source: String,
    settings: Vec<String>,
    inputs_only: bool,
    certain: bool,
}

struct Reader<'a> {
    files: &'a Files,
    sources: &'a Sources,
    env: &'a BTreeMap<String, String>,
    /// The target names the images of its containers, so a command may start them.
    containers: bool,
    queue: Vec<Line>,
    /// What was followed: a file, with the recipes taken from it.
    seen: BTreeMap<Visit, BTreeMap<PathBuf, u8>>,
    found: Reach,
    reasons: BTreeSet<(Option<String>, String)>,
    callers: BTreeMap<String, BTreeSet<String>>,
}

/// What `commands`, each with the folder it runs in, reach in the checkout of `files`. `Err` for a
/// command whose pass says nothing about the files: one that chooses its own tests, or one that
/// asks a program with a state of its own. One that starts containers is such a program, unless
/// `containers` says that the target names their images.
pub(super) fn reach(
    sources: &Sources,
    files: &Files,
    env: &BTreeMap<String, String>,
    containers: bool,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>)>,
) -> Result<Reach, Unkeyable> {
    let mut reader = Reader {
        sources,
        files,
        env,
        containers,
        queue: Vec::new(),
        seen: BTreeMap::new(),
        found: Reach::default(),
        reasons: BTreeSet::new(),
        callers: BTreeMap::new(),
    };
    for (folder, argv) in commands {
        let folder = folder.strip_prefix(files.root()).unwrap_or(&folder);
        reader.enqueue(Line {
            words: argv,
            settings: Vec::new(),
            opaque: false,
            inputs_only: false,
            folders: vec![folder.to_owned()],
            depth: 0,
            from: None,
            task: None,
            certain: true,
        });
    }
    while let Some(line) = reader.queue.pop() {
        reader.judge(&line);
        reader.follow(&line);
        reader.found.words.extend(line.words);
    }
    if reader.reasons.is_empty() {
        Ok(reader.found)
    } else {
        Err(reader.explain())
    }
}

impl Reader<'_> {
    /// A new caller only has to propagate directories not already resolved
    /// from this source at an equal or shallower depth.
    fn first(&mut self, source: String, line: &mut Line) -> bool {
        let mut settings = line.settings.clone();
        settings.sort_unstable();
        settings.dedup();
        let visit = Visit {
            source,
            settings,
            inputs_only: line.inputs_only,
            certain: line.certain,
        };
        let reached = self.seen.entry(visit).or_default();
        line.folders.retain(|folder| {
            let depth = reached.entry(folder.clone()).or_insert(u8::MAX);
            let new = line.depth < *depth;
            *depth = (*depth).min(line.depth);
            new
        });
        !line.folders.is_empty()
    }

    fn uncertain(&mut self, line: &Line, at: usize) {
        if line.inputs_only {
            return;
        }
        self.found.git = true;
        self.found.computed.insert(format!(
            "{}:{at}",
            line.from.as_deref().unwrap_or("command")
        ));
    }

    fn enqueue(&mut self, mut line: Line) {
        if line.words.is_empty() {
            return;
        }
        if !line.opaque {
            // The wrapper can select a Python environment or a toolchain of its own.
            let skip = line.words.len() - argv::program(&line.words).len();
            line.settings.extend(
                line.words[..skip]
                    .iter()
                    .filter(|word| word.contains('='))
                    .cloned(),
            );
            let program = argv::program(&line.words);
            if !matches!(argv::action(program), argv::Action::Shell(_)) {
                let data = skip + argv::data_start(program);
                self.candidates(&line, &line.words[..data], false);
                self.candidates(&line, &line.words[data..], true);
            }
            self.found.words.extend(line.words.drain(..skip));
            if let argv::Action::Shell(body) = argv::action(&line.words) {
                if line.depth < DEEPEST {
                    line.depth += 1;
                    let expanded;
                    let body = if body.starts_with('$') && !body.contains(char::is_whitespace) {
                        expanded = expand(body, self.env);
                        if expanded.is_empty() {
                            self.uncertain(&line, 1);
                        }
                        expanded.as_str()
                    } else {
                        body
                    };
                    self.commands(&line, &self.sources.shell(body));
                } else {
                    self.uncertain(&line, 1);
                }
                return;
            }
            for word in &mut line.words {
                if word.contains('$') {
                    *word = expand(word, self.env);
                }
            }
        }
        self.queue.push(line);
    }

    fn candidates(&mut self, parent: &Line, words: &[String], data: bool) {
        if words.is_empty() {
            return;
        }
        let words = words
            .iter()
            .flat_map(|w| split(&expand(w, self.env)).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        if !words.is_empty() {
            self.queue.push(Line {
                words,
                opaque: true,
                inputs_only: parent.inputs_only || data,
                ..parent.clone()
            });
        }
    }

    fn commands(&mut self, parent: &Line, commands: &Commands) {
        if commands.unknown {
            self.uncertain(parent, 1);
        }
        let mut settings = parent.settings.clone();
        settings.extend(commands.settings.iter().cloned());
        let inherited = Line {
            settings: settings.clone(),
            ..parent.clone()
        };
        self.candidates(&inherited, &commands.possible, false);
        self.candidates(&inherited, &commands.data, true);
        for &at in &commands.computed {
            self.uncertain(parent, at);
        }
        let mut folders = parent.folders.clone();
        for Call { words: argv, cwd } in &commands.calls {
            if let [cd, dir, ..] = argv.as_slice()
                && cd == "cd"
            {
                for folder in &parent.folders {
                    if let Some(next) = follow::joined(folder, dir)
                        && !folders.contains(&next)
                        && self.files.holds_folder(&next)
                    {
                        folders.push(next);
                    }
                }
            }
            let mut at = folders.clone();
            if let Some(cwd) = cwd {
                at.extend(folders.iter().filter_map(|dir| follow::joined(dir, cwd)));
            }
            self.enqueue(Line {
                words: argv.clone(),
                folders: at,
                settings: settings.clone(),
                ..parent.clone()
            });
        }
    }
}

impl Reach {
    /// The answers may name the branch.
    pub(super) fn asks_branch(&self) -> bool {
        BRANCH.iter().any(|word| self.words.contains(*word))
    }
}

/// `text` with the value of each variable that the target's environment has, and without the names
/// of the others, so `$ROOT/x.sh` still names the script. A name that leads to a database session
/// stays, because the session is there only when the command runs.
fn expand(text: &str, env: &BTreeMap<String, String>) -> String {
    let mut parts = text.split('$');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let bare = part.trim_start_matches(['{', '(']);
        let end = bare
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(bare.len());
        let (name, rest) = bare.split_at(end);
        let closed = rest.strip_prefix(['}', ')']);
        let value = env.get(name).map(String::as_str);
        let value = value.unwrap_or_else(|| if names_session(name) { name } else { "" });
        match (bare.len() == part.len(), closed) {
            (true, _) => out.extend([value, rest]),
            (false, Some(rest)) => out.extend([value, rest]),
            _ => out.extend([" ", part]),
        }
    }
    out
}

/// A word that is a shell line counts as each of its words.
fn split(text: &str) -> impl Iterator<Item = String> {
    text.split(|c: char| c.is_whitespace() || "\"'`;|&()$<>".contains(c))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
}

/// The words of a script, without the lines that are comments.
fn script(text: &str) -> Vec<String> {
    let comment = |line: &&str| {
        let line = line.trim_start();
        ["#", "//", "/*", "* ", "--", "rem ", "REM "]
            .iter()
            .any(|mark| line.starts_with(mark))
    };
    let lines = text.lines().filter(|line| !comment(line));
    let words = lines.flat_map(|line| line.split([',', '[', ']', '{', '}']));
    words.flat_map(split).collect()
}

fn names_session(word: &str) -> bool {
    SESSION_NAMES.iter().any(|name| word.contains(name))
}

#[cfg(test)]
mod tests;
