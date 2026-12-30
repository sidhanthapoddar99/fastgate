//! Finds the projects of a repository from its file list and their manifests, and writes the
//! smallest config that checks them. No tool of the project starts. What the manifests do not
//! prove becomes no boundary: it is left out, with the reason.

mod cmake;
mod cover;
pub(crate) mod dotnet;
mod go;
mod javascript;
mod links;
pub mod project_folder;
mod python;
mod render;
mod rust;
mod script;
#[cfg(test)]
mod tests;
mod tools;
pub(crate) mod tree;
mod unity;
mod untold;

pub use cover::uncovered;
pub(crate) use script::plain_runner;

use crate::config::form::facts::Facts;
use crate::config::form::keys::boundary::TestTool;
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;
use links::{Project, family};
use project_folder::NewFile;
use std::path::Path;
use tools::Kind;
use tree::{Tree, folder, within};

/// What the manifests of one repository say about its checks.
#[derive(Debug, Default)]
pub struct Found {
    pub parts: Vec<Part>,
    pub left_out: Vec<LeftOut>,
    /// The config that checks the parts: `fastgate.yaml` and a file for each boundary.
    pub project: String,
    pub boundaries: Vec<NewFile>,
}

/// One part of the code, which gets a boundary.
#[derive(Debug)]
pub struct Part {
    /// The boundary's name.
    pub name: String,
    /// The manifest that proves it.
    pub source: String,
    pub language: Language,
    /// What runs its tests, or `None` for code whose tests nothing proves.
    pub runner: Option<Runner>,
    tests: Tests,
    typecheck_off: Option<String>,
}

impl Part {
    /// Its folder from the project root, empty for the root itself.
    pub fn at(&self) -> &str {
        folder(&self.source)
    }
}

/// What the manifests say about the tests of a part.
#[derive(Debug)]
enum Tests {
    /// Nothing. Tests that are there all the same run with this tool, when the project has one.
    Unnamed(Option<Runner>),
    /// One tool runs them, with these settings where they are not the normal ones.
    Suite(Suite),
    /// Only the project's own command is known.
    Command(Vec<String>),
    /// Its boundary runs none, for this reason.
    Off(String),
}

#[derive(Debug, Default)]
struct Suite {
    /// The original package command if the boundary cannot use the whole folder.
    fallback: Option<Vec<String>>,
    tool: Option<TestTool>,
    /// From the project root.
    files: Vec<String>,
    flags: Vec<String>,
}

/// Something that could be tested and has no boundary, or a check that none makes.
#[derive(Debug)]
pub struct LeftOut {
    pub at: String,
    pub why: String,
}

impl LeftOut {
    /// The entry on one line, so a name from the project can never end a comment.
    pub fn line(&self) -> String {
        format!("{}: {}", self.at, self.why).replace(char::is_control, " ")
    }
}

/// Finds the projects among `files`, the paths under `root` that Git tracks or would add.
pub fn scan(root: &Path, files: &[String]) -> Found {
    let mut scan = Scan {
        tree: Tree::new(root, files),
        facts: Facts::new(root),
        parts: Vec::new(),
        left_out: Vec::new(),
        projects: Vec::new(),
    };
    rust::find(&mut scan);
    go::find(&mut scan);
    python::find(&mut scan);
    javascript::find(&mut scan);
    cmake::find(&mut scan);
    dotnet::find(&mut scan);
    unity::find(&mut scan);
    let lanes = links::lanes(&scan.parts, &scan.projects, &scan.tree);
    untold::settle(&mut scan, &lanes);
    render::found(scan, &lanes)
}

/// One scan while it runs.
struct Scan<'a> {
    tree: Tree<'a>,
    /// What the config's reader finds in the code by itself, so that the config need not say it.
    facts: Facts<'a>,
    parts: Vec<Part>,
    left_out: Vec<LeftOut>,
    /// Every manifest with what it needs, also those that give no part.
    projects: Vec<Project>,
}

impl Scan<'_> {
    /// Adds a part in the folder of `source`, which gives it its name.
    fn add(&mut self, language: Language, source: &str, runner: Option<Runner>, tests: Tests) {
        let at = folder(source);
        let name = self.name(language, at);
        let typecheck_off = Kind::Typecheck
            .runner(&self.facts, language, at)
            .and_then(|runner| self.facts.check_project(runner, at).err())
            .map(|name| {
                format!(
                    "no {name} here or above. Add the project's typecheck command as a custom check"
                )
            });
        if let Some(why) = &typecheck_off {
            self.leave(source, why.as_str());
        }
        self.parts.push(Part {
            name,
            source: source.to_owned(),
            language,
            runner,
            tests,
            typecheck_off,
        });
    }

    fn suite(&mut self, language: Language, source: &str, runner: Runner, suite: Suite) {
        self.add(language, source, Some(runner), Tests::Suite(suite));
    }

    /// Adds the project of the manifest `source` for its lint, format and type check, when a tool
    /// of the project does one of them and no other part has the code. `tool` would run its tests.
    fn without_tests(
        &mut self,
        (language, tool): (Language, Option<Runner>),
        source: &str,
        ends: &[&str],
    ) {
        let at = folder(source);
        let left_out = self.left_out.iter().any(|left| left.at == source);
        if !left_out && self.has_own_code(language, at, ends) && self.has_a_check(language, at) {
            self.add(language, source, None, Tests::Unnamed(tool));
        }
    }

    /// Whether the folder `at` has code that ends with one of `ends` and is in no part yet.
    fn has_own_code(&self, language: Language, at: &str, ends: &[&str]) -> bool {
        let same = |part: &&Part| family(part.language) == family(language);
        let folders: Vec<_> = self.parts.iter().filter(same).map(Part::at).collect();
        let taken = |file: &str| folders.iter().any(|folder| within(file, folder));
        let mut code = self.tree.under(at);
        code.any(|file| ends.iter().any(|end| file.ends_with(end)) && !taken(file))
    }

    fn has_a_check(&self, language: Language, at: &str) -> bool {
        let mut kinds = Kind::ALL.iter();
        kinds.any(|kind| kind.comes(&self.facts, language, at))
    }

    /// The folder's path, or the language in the main folder. A second language in the folder adds
    /// its own word.
    fn name(&self, language: Language, at: &str) -> String {
        let word = |c: char| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        };
        let plain: String = at.chars().map(word).collect();
        let plain = plain.trim_matches('-');
        let taken = |name: &str| self.parts.iter().any(|part| part.name == name);
        let mut name = match plain {
            "" => language.word().to_owned(),
            _ if taken(plain) => format!("{plain}-{}", language.word()),
            _ => plain.to_owned(),
        };
        // `a/b` and `a-b` give one name.
        while taken(&name) {
            name.push_str("-2");
        }
        name
    }

    fn leave(&mut self, at: &str, why: impl Into<String>) {
        let (at, why) = (at.to_owned(), why.into());
        self.left_out.push(LeftOut { at, why });
    }

    /// The value of a manifest, or a note that it could not be read. One broken manifest never
    /// hides the other projects.
    fn kept<T>(&mut self, file: &str, read: Result<T, String>) -> Option<T> {
        read.map_err(|why| self.leave(file, why)).ok()
    }
}
