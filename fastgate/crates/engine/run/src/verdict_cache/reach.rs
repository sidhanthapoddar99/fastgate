//! The words that a target's commands reach: their own, and those of the scripts and recipes they
//! name. Only files that Git lists are read, each once, and nothing is started. What cannot be
//! followed counts as a mention of Git, because then nobody knows what it asks.

mod argv;
mod built;
mod checkout;
pub use built::built_in;
pub(super) use built::starts;
pub(super) use checkout::{Checkout, Names};
mod follow;
pub(super) use follow::ends_as_script;
mod javascript;
mod judge;
mod proof;
mod python;
pub use proof::check_data_names;
mod shell;

pub(crate) use argv::resources::{inner_tools, resource_calls, resource_scripts, shell_source};
mod source;
pub(super) use source::Sources;
mod recipes;

use super::self_selecting::base;
use fastgate_cache::Unkeyable;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// How many scripts may lie between a command and a word.
const DEEPEST: u8 = 4;

/// Programs whose state is in no file of the checkout, beside those that start containers.
const ELSEWHERE: [&str; 3] = ["kubectl", "scp", "ssh"];

/// Words that ask Git for the name of the branch, which two checkouts of one commit differ in.
const BRANCH: [&str; 4] = ["--abbrev-ref", "--show-current", "branch", "symbolic-ref"];

/// What a command may ask for although no file it reads shows the answer.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Allowed {
    /// The target names the images of its containers, so a command may start them.
    pub(super) containers: bool,
    /// The key holds the whole checkout with Git's own state, and its pass says only that the
    /// target was green a short while ago. So a command may ask Git and any program with a state
    /// of its own, but not choose its tests by an earlier run.
    pub(super) everything: bool,
}

/// What the words say about a target.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Reach {
    pub(super) words: BTreeSet<String>,
    /// A command may ask Git something, so the state of the repository is an input.
    pub(super) git: bool,
    pub(super) computed: BTreeSet<String>,
    /// The first computed site encountered in traversal order (matches `followed_to_doubt`).
    pub(super) first_computed: Option<String>,
    /// A literal script was listed, but outside the original content scope.
    pub(super) needs_checkout: bool,
    /// Every source the scan read must still count after the boundary is applied.
    pub(super) sources: BTreeSet<PathBuf>,
    /// What the commands and the sources call, by the name they use.
    pub(super) programs: BTreeSet<String>,
    pub(super) declarations: BTreeSet<(String, String)>,
    pub(super) data_files: BTreeSet<PathBuf>,
    /// The scripts that the words of each command name and that Git does not list, by the place
    /// of the command, relative to the checkout's top. Nothing in them was followed.
    pub(super) unlisted: BTreeSet<(usize, PathBuf)>,
    declared_paths: BTreeSet<PathBuf>,
    /// The container engines that a command starts, when the target names its images.
    pub(super) engines: BTreeSet<&'static str>,
    /// The words and engines that each command reached, by its place among the commands, so a
    /// check that asks a tool asks it only in the context of the commands that reach it.
    by_command: BTreeMap<usize, (BTreeSet<String>, BTreeSet<&'static str>)>,
}

#[derive(Default)]
struct Commands {
    calls: Vec<Call>,
    possible: Vec<String>,
    data: Vec<proof::Inert>,
    diagnostics: Vec<proof::Inert>,
    declared: BTreeSet<String>,
    settings: Vec<String>,
    computed: BTreeSet<usize>,
    unknown: bool,
}

#[derive(Default)]
struct Call {
    words: Vec<String>,
    cwd: Option<String>,
    /// What the `cd` before it in the same shell name, in their order. One with other words than
    /// a folder is empty.
    cds: Vec<String>,
}
impl From<Vec<String>> for Call {
    fn from(words: Vec<String>) -> Self {
        Self {
            words,
            ..Self::default()
        }
    }
}

impl Commands {
    fn append(&mut self, other: Self) {
        self.calls.extend(other.calls);
        self.possible.extend(other.possible);
        self.data.extend(other.data);
        // An embedded program has a caller that can consume its diagnostics.
        for message in other.diagnostics {
            self.possible.extend_from_slice(message.words());
        }
        self.declared.extend(other.declared);
        self.settings.extend(other.settings);
        self.computed.extend(other.computed);
        self.unknown |= other.unknown;
    }
}

/// Parsed program positions, all original arguments, or the words of a source file.
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Call,
    Arguments,
    Source,
}

#[derive(Clone)]
struct Line {
    /// The top-level command this call came from.
    entry: usize,
    words: Vec<String>,
    settings: Vec<String>,
    origin: Origin,
    proof: Option<proof::Inert>,
    inline: u8,
    terminal: bool,
    /// Where its relative paths may begin, relative to the checkout's top.
    folders: Vec<PathBuf>,
    depth: u8,
    /// The file that holds it. `None` for the config's own words.
    from: Option<String>,
    task: Option<String>,
    /// The words run whenever the target does, as a script may hold some that never do.
    certain: bool,
    /// The file that holds it was started or sourced, and not only named in a text that nobody
    /// could read as a command.
    started: bool,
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
    /// The launch context of the command the line came from: one script read in two
    /// environments can reach other programs in each.
    context: usize,
    source: String,
    forwarded: Vec<String>,
    settings: Vec<String>,
    terminal: bool,
    inert: bool,
    certain: bool,
}

struct Reader<'a> {
    files: &'a dyn Checkout,
    sources: &'a Sources,
    /// The environment each command starts with, by its place among the commands. A line reads
    /// the one of the command it came from.
    envs: Vec<&'a BTreeMap<String, String>>,
    /// The launch context of each command: the place of the first command that starts in the same
    /// folder with the same environment.
    contexts: Vec<usize>,
    allowed: Allowed,
    /// When false (`followed` / `followed_to_doubt`), refusal reasons and per-command word tables
    /// are never read, so skip computing them.
    record_reasons: bool,
    queue: Vec<Line>,
    /// What was followed: a file, with the recipes taken from it.
    seen: BTreeMap<Visit, BTreeMap<PathBuf, u8>>,
    found: Reach,
    reasons: judge::Refusals,
    callers: BTreeMap<String, BTreeSet<String>>,
}

/// What `commands`, each with the folder it runs in and the environment it starts with, reach in
/// the checkout of `files`. `Err` for a
/// command whose pass says nothing about the files: one that chooses its own tests, or one that
/// asks a program with a state of its own, unless `allowed` says otherwise.
pub(super) fn reach<'a, 'e: 'a>(
    sources: &'a Sources,
    files: &'a dyn Checkout,
    allowed: Allowed,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>, &'e BTreeMap<String, String>)>,
    preparation: Option<&mut Option<Unkeyable>>,
) -> Result<Reach, Unkeyable> {
    let reader = walk(sources, files, allowed, true, commands);
    if !reader.reasons.is_empty() {
        let why = reader.explain();
        // Shared steps still need the file proof of an always-fresh
        // command. Return its veto before any pass lookup is possible.
        let Some(refusal) = preparation else {
            return Err(why);
        };
        refusal.get_or_insert(why);
    }
    Ok(reader.found)
}

/// As [`reach`] for commands that run before a check. They make or start something, so one of them
/// may well ask a program that has a state of its own.
pub(super) fn followed<'a, 'e: 'a>(
    sources: &'a Sources,
    files: &'a dyn Checkout,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>, &'e BTreeMap<String, String>)>,
) -> Reach {
    walk(sources, files, FREE, false, commands).found
}

/// As [`followed`], up to the first name that nobody can follow. Then every file counts, and what
/// else the commands reach adds nothing.
pub(super) fn followed_to_doubt<'a, 'e: 'a>(
    sources: &'a Sources,
    files: &'a dyn Checkout,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>, &'e BTreeMap<String, String>)>,
) -> Reach {
    let mut reader = started(sources, files, FREE, false, commands);
    while reader.found.computed.is_empty() && reader.step() {}
    reader.found
}

const FREE: Allowed = Allowed {
    containers: true,
    everything: true,
};

fn walk<'a, 'e: 'a>(
    sources: &'a Sources,
    files: &'a dyn Checkout,
    allowed: Allowed,
    record_reasons: bool,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>, &'e BTreeMap<String, String>)>,
) -> Reader<'a> {
    let mut reader = started(sources, files, allowed, record_reasons, commands);
    while reader.step() {}
    reader
}

/// The reader with each of `commands` still to follow.
fn started<'a, 'e: 'a>(
    sources: &'a Sources,
    files: &'a dyn Checkout,
    allowed: Allowed,
    record_reasons: bool,
    commands: impl IntoIterator<Item = (PathBuf, Vec<String>, &'e BTreeMap<String, String>)>,
) -> Reader<'a> {
    let mut reader = Reader {
        sources,
        files,
        envs: Vec::new(),
        contexts: Vec::new(),
        allowed,
        record_reasons,
        queue: Vec::new(),
        seen: BTreeMap::new(),
        found: Reach::default(),
        reasons: Default::default(),
        callers: BTreeMap::new(),
    };
    let mut places = Vec::new();
    for (entry, (folder, argv, env)) in commands.into_iter().enumerate() {
        let same = |(at, seen): &(PathBuf, &BTreeMap<String, String>)| {
            *at == folder && std::ptr::eq(*seen, env)
        };
        let context = places.iter().position(same).unwrap_or(entry);
        places.push((folder.clone(), env));
        reader.contexts.push(context);
        reader.envs.push(env);
        let folder = folder.strip_prefix(files.root()).unwrap_or(&folder);
        let terminal = proof::direct(&argv, env);
        reader.enqueue(Line {
            entry,
            words: argv,
            settings: Vec::new(),
            origin: Origin::Call,
            proof: None,
            inline: 0,
            terminal,
            folders: vec![folder.to_owned()],
            depth: 0,
            from: None,
            task: None,
            certain: true,
            started: true,
        });
    }
    reader
}

impl Reader<'_> {
    /// Follows the next line, and gives whether there was one.
    fn step(&mut self) -> bool {
        let Some(line) = self.queue.pop() else {
            return false;
        };
        if line.origin == Origin::Call && line.started {
            self.found.programs.extend(line.words.first().cloned());
        }
        self.judge(&line);
        self.follow(&line);
        if self.record_reasons {
            self.found.saw(line.entry, line.words);
        } else {
            self.found.words.extend(line.words);
        }
        true
    }

    /// A new caller only has to propagate directories not already resolved
    /// from this source at an equal or shallower depth.
    fn first(&mut self, source: String, line: &mut Line) -> bool {
        self.first_with(source, line, &[])
    }

    fn first_with(&mut self, source: String, line: &mut Line, forwarded: &[String]) -> bool {
        let mut settings = line.settings.clone();
        settings.sort_unstable();
        settings.dedup();
        let visit = Visit {
            context: self.contexts[line.entry],
            source,
            forwarded: forwarded.to_vec(),
            settings,
            terminal: line.terminal,
            inert: line.proof.is_some(),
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
        if line.proof.is_some() {
            return;
        }
        self.found.git = true;
        let site = format!("{}:{at}", line.from.as_deref().unwrap_or("command"));
        if self.found.first_computed.is_none() {
            self.found.first_computed = Some(site.clone());
        }
        self.found.computed.insert(site);
    }

    fn enqueue(&mut self, mut line: Line) {
        if line.words.is_empty() {
            return;
        }
        if line.origin == Origin::Call {
            // The wrapper can select a Python environment or a toolchain of its own.
            let skip = line.words.len() - argv::program(&line.words).len();
            line.settings.extend(
                line.words[..skip]
                    .iter()
                    .filter(|word| word.contains('='))
                    .cloned(),
            );
            if let argv::Action::Shell(body) = argv::action(&line.words[skip..]) {
                self.inline(&line, body);
                return;
            }
            self.candidates(&line, &line.words, Origin::Arguments);
            if self.record_reasons {
                self.found.saw(line.entry, line.words.drain(..skip));
            } else {
                self.found.words.extend(line.words.drain(..skip));
            }
            for word in &mut line.words {
                if word.contains('$') {
                    *word = expand(word, self.envs[line.entry]);
                }
            }
        }
        self.queue.push(line);
    }

    fn inline(&mut self, line: &Line, body: &str) {
        if line.inline >= 8 {
            self.candidates(line, &line.words, Origin::Arguments);
            self.uncertain(line, 1);
            return;
        }
        let expanded;
        let source = if body.starts_with('$') && !body.contains(char::is_whitespace) {
            expanded = expand(body, self.envs[line.entry]);
            if expanded.is_empty() {
                self.uncertain(line, 1);
            }
            expanded.as_str()
        } else {
            body
        };
        let commands = self.sources.shell(source);
        // The shell can execute any trailing positional parameter. Only
        // substitute the exact body whose diagnostic spans were proved.
        if !line.terminal || commands.diagnostics.is_empty() || source != body {
            self.candidates(line, &line.words, Origin::Arguments);
        } else {
            let mut words = line.words.clone();
            if let Some(at) = line
                .words
                .iter()
                .position(|arg| std::ptr::eq(arg.as_str(), body))
            {
                words[at] = commands.possible.join(" ");
            }
            self.candidates(line, &words, Origin::Arguments);
        }
        self.commands(
            &Line {
                inline: line.inline + 1,
                ..line.clone()
            },
            &commands,
        );
    }

    fn candidates<'w>(
        &mut self,
        parent: &Line,
        words: impl IntoIterator<Item = &'w String>,
        origin: Origin,
    ) {
        let env = self.envs[parent.entry];
        let mut out = Vec::new();
        for w in words {
            if w.contains('$') {
                let expanded = expand(w, env);
                out.extend(split(&expanded));
            } else {
                out.extend(split(w));
            }
        }
        if !out.is_empty() {
            self.queue.push(Line {
                words: out,
                origin,
                ..parent.clone()
            });
        }
    }

    fn commands(&mut self, parent: &Line, commands: &Commands) {
        self.with_arguments(parent, commands, &[]);
    }

    fn with_arguments(&mut self, parent: &Line, commands: &Commands, forwarded: &[String]) {
        if commands.unknown {
            self.uncertain(parent, 1);
        }
        let mut settings = parent.settings.clone();
        settings.extend(commands.settings.iter().cloned());
        let inherited = Line {
            terminal: false,
            settings,
            ..parent.clone()
        };
        self.evidence(parent, &inherited, commands);
        self.launches(&inherited, commands, forwarded);
    }

    fn evidence(&mut self, parent: &Line, inherited: &Line, commands: &Commands) {
        let extra = commands
            .diagnostics
            .iter()
            .filter(|_| !parent.terminal)
            .flat_map(|p| p.words());
        self.candidates(
            inherited,
            commands.possible.iter().chain(extra),
            Origin::Source,
        );
        self.found
            .record_data(self.files.root(), parent, &commands.declared);
        for proof in commands
            .data
            .iter()
            .chain(commands.diagnostics.iter().filter(|_| parent.terminal))
        {
            let data = Line {
                proof: Some(proof.clone()),
                ..inherited.clone()
            };
            self.candidates(&data, proof.words(), Origin::Source);
        }
        for &at in &commands.computed {
            self.uncertain(parent, at);
        }
    }

    fn launches(&mut self, parent: &Line, commands: &Commands, forwarded: &[String]) {
        let mut folders = parent.folders.clone();
        for Call {
            words: argv, cwd, ..
        } in &commands.calls
        {
            if let [cd, dir, ..] = argv.as_slice()
                && cd == "cd"
            {
                for folder in &parent.folders {
                    if let Some(next) = follow::joined(self.files, folder, dir)
                        && !folders.contains(&next)
                    {
                        self.found.data_in(&next, &commands.declared);
                        if self.files.holds_folder(&next) {
                            folders.push(next);
                        }
                    }
                }
            }
            let mut at = folders.clone();
            if let Some(cwd) = cwd {
                for next in folders
                    .iter()
                    .filter_map(|dir| follow::joined(self.files, dir, cwd))
                {
                    self.found.data_in(&next, &commands.declared);
                    at.push(next);
                }
            }
            self.enqueue(Line {
                words: argv.iter().chain(forwarded).cloned().collect(),
                folders: at,
                ..parent.clone()
            });
        }
    }
}

impl Reach {
    /// The words and engines that the commands `of` picks reached, and nothing else. It keeps
    /// them per command, so a second pick narrows the first.
    pub(super) fn reached_by(&self, of: impl Fn(usize) -> bool) -> Self {
        let mut reached = Self::default();
        for (entry, (words, engines)) in self.by_command.iter().filter(|(entry, _)| of(**entry)) {
            reached.saw(*entry, words.iter().cloned());
            for engine in engines {
                reached.starts(*entry, engine);
            }
        }
        reached
    }

    /// Records that the command at `entry` reached `words`.
    fn saw(&mut self, entry: usize, words: impl IntoIterator<Item = String>) {
        let by_command = &mut self.by_command.entry(entry).or_default().0;
        for word in words {
            by_command.insert(word.clone());
            self.words.insert(word);
        }
    }

    /// Records that the command at `entry` starts the container engine `engine`.
    fn starts(&mut self, entry: usize, engine: &'static str) {
        self.by_command.entry(entry).or_default().1.insert(engine);
        self.engines.insert(engine);
    }

    pub(super) fn data_note(&self) -> String {
        self.declarations
            .iter()
            .map(|(source, name)| {
                format!(". `checks.data-names` says that {name} in {source} is data")
            })
            .collect()
    }

    /// With `said` the project says in `reads` what the commands open. Then a name that nobody can
    /// follow adds nothing, and Git counts only for a command that asks it by name.
    pub(super) fn limited(mut self, said: bool) -> Self {
        if said && !self.computed.is_empty() {
            self.computed.clear();
            self.first_computed = None;
            self.git = self.programs.iter().any(|name| base(name) == "git");
        }
        self
    }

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
        let value = env.get(name).map_or("", String::as_str);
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
