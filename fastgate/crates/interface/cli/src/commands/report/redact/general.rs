//! What makes a report general: the names that a project gave its parts, checks, services and steps
//! become a kind and a number, and its own files become `<file>`. A name of common words alone, such
//! as `api.unit`, stays, because it says nothing about the project and keeps the report readable.

use fastgate_workspace::config::project::ProjectFile;
use serde_json::Value;

/// What stands for a file of the project.
const FILE: &str = "<file>";
/// What stands for any other name that fastgate quoted.
const NAME: &str = "<name>";

/// Words that say nothing about the project that uses them in a name.
const COMMON: &[&str] = &[
    "all",
    "api",
    "app",
    "apps",
    "backend",
    "bench",
    "browser",
    "build",
    "cache",
    "check",
    "checks",
    "cli",
    "client",
    "common",
    "config",
    "core",
    "database",
    "db",
    "default",
    "desktop",
    "doc",
    "docker",
    "docs",
    "e2e",
    "end",
    "engine",
    "fast",
    "fmt",
    "format",
    "frontend",
    "fuzz",
    "go",
    "infra",
    "integration",
    "javascript",
    "kafka",
    "lib",
    "libs",
    "lint",
    "load",
    "local",
    "main",
    "migrations",
    "minio",
    "mobile",
    "mysql",
    "nats",
    "node",
    "package",
    "packages",
    "part",
    "perf",
    "postgres",
    "postgresql",
    "project",
    "python",
    "redis",
    "repo",
    "root",
    "rust",
    "s3",
    "schema",
    "scripts",
    "server",
    "service",
    "services",
    "shared",
    "slow",
    "smoke",
    "sql",
    "sqlite",
    "step",
    "storage",
    "test",
    "tests",
    "to",
    "tools",
    "tui",
    "typecheck",
    "types",
    "typescript",
    "ui",
    "unit",
    "wasm",
    "web",
    "worker",
    "workers",
];

/// The extensions of source files: such a name goes even without a folder before it.
const SOURCE: &[&str] = &["go", "jsx", "py", "rs", "sh", "sql", "ts", "tsx"];

/// Whether every word of `name` is a common one or a number.
fn common(name: &str) -> bool {
    name.split(['.', '-', '_'])
        .all(|word| COMMON.contains(&word) || word.bytes().all(|b| b.is_ascii_digit()))
}

/// Each telling name of the project with what stands for it, the longest first.
#[derive(Debug, Default)]
pub(crate) struct Names(Vec<(String, String)>);

impl Names {
    /// The names in the project's config, and those of a run that an older config gave.
    pub(crate) fn of(project: Option<&ProjectFile>, report: Option<&Value>) -> Self {
        let mut names = Self::default();
        if let Some(project) = project {
            names.add("check", project.target.keys().map(String::as_str));
            names.add("part", project.boundary.keys().map(String::as_str));
            names.add("service", project.resource.keys().map(String::as_str));
            let steps = project.step.keys().chain(project.recipe.keys());
            names.add("step", steps.map(String::as_str));
        }
        if let Some(report) = report {
            let each = |list: &str, key: &'static str| {
                let list = report[list].as_array().into_iter().flatten();
                list.filter_map(move |one| one[key].as_str())
            };
            names.add("check", each("targets", "name"));
            names.add("check", each("left_out", "target"));
        }
        names
            .0
            .sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        names
    }

    /// Adds the names of one kind, numbered on from those that it has.
    fn add<'a>(&mut self, kind: &str, names: impl Iterator<Item = &'a str>) {
        let of_kind = |(_, with): &&(String, String)| with.starts_with(kind);
        let mut number = self.0.iter().filter(of_kind).count();
        for name in names.filter(|name| !common(name)) {
            if self.0.iter().all(|(known, _)| known != name) {
                number += 1;
                self.0.push((name.to_owned(), format!("{kind}-{number}")));
            }
        }
    }

    /// `text` with each name replaced where it stands as a whole word.
    pub(super) fn apply(&self, text: &str) -> (String, usize) {
        let (mut text, mut count) = (text.to_owned(), 0);
        for (name, with) in &self.0 {
            let (out, n) = super::replace_bounded(&text, name, with, true, super::boundary);
            (text, count) = (out, count + n);
        }
        (text, count)
    }
}

/// `text` with each relative path of the project's files as `<file>`.
pub(super) fn files(text: &str) -> (String, usize) {
    each_word(text, |word| own_file(word).then_some(FILE))
}

/// One of fastgate's sentences without what it quotes from the project: a quoted command, name or
/// pattern, and the path of a test. fastgate's own commands and flags stay.
pub(crate) fn sentence(text: &str) -> String {
    let own =
        |quoted: &str| quoted.starts_with("fastgate") || quoted.starts_with("--") || common(quoted);
    let mut out = String::with_capacity(text.len());
    for (at, part) in text.split('`').enumerate() {
        if at > 0 {
            out.push('`');
        }
        out.push_str(if at % 2 == 1 && !own(part) {
            NAME
        } else {
            part
        });
    }
    each_word(&out, |word| word.contains("::").then_some(NAME)).0
}

/// Each word of `text` as `with` gives it, and how many it replaced.
fn each_word(text: &str, with: impl Fn(&str) -> Option<&'static str>) -> (String, usize) {
    let edge = |c: char| c.is_whitespace() || "\"'`(),;=[]{}<>|".contains(c);
    let (mut out, mut count) = (String::with_capacity(text.len()), 0);
    for piece in text.split_inclusive(edge) {
        let word = piece.trim_end_matches(edge);
        // A sentence may end right after a word: its dot or colon is not the word's.
        let bare = word.trim_end_matches(['.', ':', '!', '?']);
        match with(bare) {
            Some(with) => {
                out.push_str(with);
                out.push_str(&piece[bare.len()..]);
                count += 1;
            }
            None => out.push_str(piece),
        }
    }
    (out, count)
}

/// Whether `word` names a file of the project: a relative path of three parts or more, a path that
/// ends in a file's extension, or a source file alone. An absolute path, a link and the files of
/// `.fastgate/` have rules of their own.
fn own_file(word: &str) -> bool {
    // A place in a file, such as `src/a.rs:12:4`, belongs to it.
    let path = word.split(':').next().unwrap_or(word);
    if word.contains("://") || path.starts_with(['/', '~']) || path.starts_with(".fastgate/") {
        return false;
    }
    let mut parts = path.trim_start_matches("./").split('/').rev();
    let last = parts.next().unwrap_or_default();
    let folders = parts.filter(|part| !part.is_empty()).count();
    let extension = last
        .rsplit_once('.')
        .filter(|(name, _)| !name.is_empty())
        .map(|(_, extension)| extension)
        .filter(|extension| {
            (1..=8).contains(&extension.len())
                && extension.bytes().any(|b| b.is_ascii_alphabetic())
                && extension.bytes().all(|b| b.is_ascii_alphanumeric())
        });
    let number = path
        .bytes()
        .all(|b| b.is_ascii_digit() || b"/.-".contains(&b));
    match folders {
        _ if number => false,
        0 => extension.is_some_and(|extension| SOURCE.contains(&extension)),
        1 => extension.is_some(),
        _ => true,
    }
}
