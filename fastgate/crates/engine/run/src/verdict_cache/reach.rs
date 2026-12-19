//! The words that a target's commands reach: their own, and those of the scripts and recipes they
//! name. Only files that Git lists are read, each once, and nothing is started. What cannot be
//! followed counts as a mention of Git, because then nobody knows what it asks.

mod argv;
mod follow;
mod javascript;
mod shell;
mod source;
pub(super) use source::Sources;
mod recipes;

use super::containers;
use super::self_selecting::{self, base};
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
    /// The container engines that a command starts, when the target names its images.
    pub(super) engines: BTreeSet<&'static str>,
}

#[derive(Default)]
struct Commands {
    calls: Vec<Vec<String>>,
    settings: Vec<String>,
    computed: BTreeSet<usize>,
    unknown: bool,
}

impl Commands {
    fn append(&mut self, other: Self) {
        self.calls.extend(other.calls);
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
    /// Where its relative paths may begin, relative to the checkout's top.
    folders: Vec<PathBuf>,
    depth: u8,
    /// The file that holds it. `None` for the config's own words.
    from: Option<String>,
    /// The words run whenever the target does, as a script may hold some that never do.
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
    seen: BTreeSet<String>,
    found: Reach,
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
        seen: BTreeSet::new(),
        found: Reach::default(),
    };
    for (folder, argv) in commands {
        let folder = folder.strip_prefix(files.root()).unwrap_or(&folder);
        reader.enqueue(Line {
            words: argv,
            settings: Vec::new(),
            opaque: false,
            folders: vec![folder.to_owned()],
            depth: 0,
            from: None,
            certain: true,
        });
    }
    while let Some(line) = reader.queue.pop() {
        reader.judge(&line)?;
        reader.follow(&line);
        reader.found.words.extend(line.words);
    }
    Ok(reader.found)
}

impl Reader<'_> {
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
            self.found.words.extend(line.words.drain(..skip));
            if let argv::Action::Shell(body) = argv::action(&line.words) {
                if line.depth < DEEPEST {
                    line.depth += 1;
                    self.commands(&line, &shell::parse(body));
                } else {
                    self.found.git = true;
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

    fn commands(&mut self, parent: &Line, commands: &Commands) {
        self.found.git |= commands.unknown;
        if let Some(path) = &parent.from {
            for at in &commands.computed {
                self.found.computed.insert(format!("{path}:{at}"));
            }
        }
        let mut folders = parent.folders.clone();
        for argv in &commands.calls {
            if let [cd, dir, ..] = argv.as_slice()
                && cd == "cd"
            {
                folders.extend(parent.folders.iter().filter_map(|p| follow::joined(p, dir)));
            }
            self.enqueue(Line {
                words: argv.clone(),
                folders: folders.clone(),
                settings: commands.settings.clone(),
                ..parent.clone()
            });
        }
    }

    fn judge(&mut self, line: &Line) -> Result<(), Unkeyable> {
        let words: Vec<&str> = line.words.iter().map(String::as_str).collect();
        let place = |from: &String| format!(" in `{from}`");
        let place = line.from.as_ref().map(place).unwrap_or_default();
        if let Some(choice) = self_selecting::choice(&words, line.certain) {
            return Err(Unkeyable(format!(
                "the target always runs, because `{choice}`{place} chooses its tests by Git's \
                 history or the last run"
            )));
        }
        let programs = if line.opaque { &words[..] } else { &words[..1] };
        let outside = |word: &&&str| ELSEWHERE.contains(&base(word));
        if let Some(program) = programs.iter().find(outside) {
            return Err(Unkeyable(format!(
                "the target always runs, because `{}`{place} has a state that no file shows",
                base(program)
            )));
        }
        if programs
            .iter()
            .any(|word| containers::engine(word).is_some())
        {
            let mut all = words.clone();
            all.extend(line.settings.iter().map(String::as_str));
            self.containers(&all, &place)?;
        }
        if let Some(word) = session(&words) {
            return Err(Unkeyable(format!(
                "the target always runs, because `{word}`{place} reaches a database session that \
                 no file shows"
            )));
        }
        self.found.git |= programs
            .iter()
            .any(|word| matches!(base(word), "eval" | "git"));
        Ok(())
    }

    /// Notes the engines that `words` start, or says why a pass cannot rest on their images.
    fn containers(&mut self, words: &[&str], place: &str) -> Result<(), Unkeyable> {
        let starts = |word: &&&str| containers::engine(word).is_some();
        let Some(program) = words.iter().find(starts).map(|word| base(word)) else {
            return Ok(());
        };
        if !self.containers {
            return Err(Unkeyable(format!(
                "the target always runs, because `{program}`{place} has a state that no file \
                 shows. `container-images` can name what its containers start from"
            )));
        }
        if let Some(word) = containers::elsewhere(words) {
            return Err(Unkeyable(format!(
                "the target always runs, because `{word}`{place} sends `{program}` to another \
                 engine, whose images are not asked for"
            )));
        }
        let engines = words.iter().filter_map(|word| containers::engine(word));
        self.found.engines.extend(engines);
        Ok(())
    }
}

/// The word among `words` that opens a database session or takes a copy from one.
fn session<'a>(words: &[&'a str]) -> Option<&'a str> {
    let own = |word: &&&str| base(word) == "wrap-db" || names_session(word);
    let pair = |pair: &&[&str]| {
        pair[1] == "db" && base(pair[0]) == "fastgate"
            || pair[0] == "db" && SESSION.contains(&pair[1])
    };
    let pair = || words.windows(2).find(pair).map(|_| "fastgate db");
    words.iter().find(own).copied().or_else(pair)
}

fn names_session(word: &str) -> bool {
    SESSION_NAMES.iter().any(|name| word.contains(name))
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

#[cfg(test)]
mod tests;
