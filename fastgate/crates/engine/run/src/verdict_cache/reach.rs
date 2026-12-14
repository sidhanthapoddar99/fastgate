//! The words that a target's commands reach: their own, and those of the scripts and recipes they
//! name. Only files that Git lists are read, each once, and nothing is started. What cannot be
//! followed counts as a mention of Git, because then nobody knows what it asks.

mod follow;
mod recipes;

use super::self_selecting::{self, base};
use fastgate_cache::Unkeyable;
use fastgate_cache::files::Files;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// How many scripts may lie between a command and a word.
const DEEPEST: u8 = 4;

/// Programs whose state is in no file of the checkout, such as a container's.
const ELSEWHERE: [&str; 8] = [
    "docker",
    "docker-compose",
    "kubectl",
    "nerdctl",
    "podman",
    "podman-compose",
    "scp",
    "ssh",
];

/// Words that ask Git for the name of the branch, which two checkouts of one commit differ in.
const BRANCH: [&str; 4] = ["--abbrev-ref", "--show-current", "branch", "symbolic-ref"];

/// What the words say about a target.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    pub(super) words: BTreeSet<String>,
    /// A command may ask Git something, so the state of the repository is an input.
    pub(super) git: bool,
}

/// One command, one recipe or one script's text.
struct Line {
    words: Vec<String>,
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
    env: &'a BTreeMap<String, String>,
    queue: Vec<Line>,
    /// What was followed: a file, with the recipes taken from it.
    seen: BTreeSet<String>,
    found: Reach,
}

/// What `commands`, each with the folder it runs in, reach in the checkout of `files`. `Err` for a
/// command whose pass says nothing about the files: one that chooses its own tests, or one that
/// asks a program with a state of its own.
pub(super) fn reach(
    files: &Files,
    env: &BTreeMap<String, String>,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>)>,
) -> Result<Reach, Unkeyable> {
    let mut reader = Reader {
        files,
        env,
        queue: Vec::new(),
        seen: BTreeSet::new(),
        found: Reach::default(),
    };
    for (folder, argv) in commands {
        let folder = folder.strip_prefix(files.root()).unwrap_or(&folder);
        reader.queue.push(Line {
            words: argv
                .iter()
                .flat_map(|word| split(&expand(word, env)).collect::<Vec<_>>())
                .collect(),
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
        let outside = |word: &&&str| ELSEWHERE.contains(&base(word));
        if let Some(program) = words.iter().find(outside) {
            return Err(Unkeyable(format!(
                "the target always runs, because `{}`{place} has a state that no file shows",
                base(program)
            )));
        }
        self.found.git |= words
            .iter()
            .any(|word| matches!(base(word), "eval" | "git"));
        Ok(())
    }
}

impl Reach {
    /// The answers may name the branch.
    pub(super) fn asks_branch(&self) -> bool {
        BRANCH.iter().any(|word| self.words.contains(*word))
    }
}

/// `text` with the value of each variable that the target's environment has, and without the names
/// of the others, so `$ROOT/x.sh` still names the script.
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
        match (bare.len() == part.len(), closed, env.get(name)) {
            (true, _, value) => out.extend([value.map_or("", String::as_str), rest]),
            (false, Some(rest), value) => out.extend([value.map_or("", String::as_str), rest]),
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
