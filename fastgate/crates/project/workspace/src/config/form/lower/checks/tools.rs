//! Which tool checks a language, and how it starts.

use super::Kind;
use crate::config::de::Sourced;
use crate::config::form::facts::{Brings, package};
use crate::config::form::keys::language::Tool;
use crate::config::form::keys::words::{Language, Text, Texts};
use crate::config::form::lower::Model;
use crate::config::form::lower::lane::Usual;
use crate::config::form::lower::out::{Place, place, placed};
use crate::config::keys::target::Runner;
use crate::init::tree::{join, resolve, upward, within};

/// How a tool starts. Nothing at all means the program of that name on `PATH`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Chosen {
    /// Neither a check nor its tool was named in the config.
    pub(crate) implicit: bool,
    /// The only version that may run.
    pub(crate) version: Option<Text>,
    pub(crate) executable: Option<Text>,
    pub(crate) launcher: Texts,
}

impl Chosen {
    pub(crate) fn same(&self, other: &Self) -> bool {
        let word = |at: &Option<Text>| at.as_ref().map(|at| at.value.clone());
        let words = |list: &[Text]| list.iter().map(|at| at.value.clone()).collect::<Vec<_>>();
        word(&self.version) == word(&other.version)
            && word(&self.executable) == word(&other.executable)
            && words(&self.launcher) == words(&other.launcher)
    }

    /// The same tool for a call that starts in the folder `to` and not in `from`.
    pub(crate) fn moved(mut self, from: &str, to: &str) -> Self {
        let own = |path: &&mut Text| from != to && !path.value.starts_with('/');
        if let Some(path) = self.executable.as_mut().filter(own) {
            path.value = seen_from(to, from, &path.value);
        }
        self
    }
}

/// How the folder `to` names what `from` names `path`.
fn seen_from(to: &str, from: &str, path: &str) -> String {
    let path = resolve(from, path).unwrap_or_else(|| join(from, path));
    let shared = upward(to).find(|dir| within(&path, dir));
    let shared = shared.map_or(0, str::len);
    let below = |path: &str| path[shared..].trim_start_matches('/').to_owned();
    let up = below(to).split('/').filter(|part| !part.is_empty()).count();
    // A name without a folder is one on `PATH`.
    let start = match up {
        0 => "./".to_owned(),
        up => "../".repeat(up),
    };
    start + &below(&path)
}

/// The tools of a kind, the usual one first, by the word that a config has for them.
fn known(language: Language, kind: Kind) -> &'static [(&'static str, Runner)] {
    match (language, kind) {
        (Language::Rust, Kind::Lint | Kind::Typecheck) => &[("clippy", Runner::Clippy)],
        (Language::Rust, Kind::Format) => &[("rustfmt", Runner::Rustfmt)],
        (Language::Python, Kind::Lint) => &[("ruff", Runner::Ruff)],
        (Language::Python, Kind::Typecheck) => &[("mypy", Runner::Mypy), ("ty", Runner::Ty)],
        (Language::TypeScript | Language::JavaScript, Kind::Lint) => &[("oxlint", Runner::Oxlint)],
        (Language::TypeScript | Language::JavaScript, Kind::Format) => &[("oxfmt", Runner::Oxfmt)],
        (Language::TypeScript, Kind::Typecheck) => {
            &[("tsc", Runner::Tsc), ("bun", Runner::BunCheck)]
        }
        _ => &[],
    }
}

/// The packages that bring a tool of the kind.
pub(super) fn packages(language: Language, kind: Kind) -> Vec<&'static str> {
    let known = known(language, kind).iter();
    known
        .map(|(word, runner)| package(*runner).unwrap_or(word))
        .collect()
}

/// The type checker whose inputs require a project file, even if the boundary disabled it.
pub(super) fn project_checker(language: Language) -> Option<Runner> {
    let &(_, runner) = known(language, Kind::Typecheck).first()?;
    super::paths::reads_project(runner).then_some(runner)
}

/// The tool of the language's file, else the first one that the project has. `None` when it has
/// none, and then there is no such check.
pub(crate) fn choose(
    model: &mut Model<'_>,
    usual: &Usual,
    language: Language,
    kind: Kind,
    (root, said): (&Text, &Option<Place>),
) -> Option<(Runner, Chosen)> {
    let known = known(language, kind);
    let tool = match kind {
        Kind::Lint => &usual.tools.lint,
        Kind::Format => &usual.tools.format,
        Kind::Typecheck => &usual.tools.typecheck,
    };
    let Some(tool) = tool else {
        let has =
            |(_, runner): &&(&str, Runner)| model.facts.brings(&root.value, *runner) == Brings::Yes;
        let found = known.iter().find(has);
        // Someone who writes the check down wants it, so a missing tool is told when it runs.
        let found = found.or_else(|| known.first().filter(|_| said.is_some()));
        let (_, runner) = found?;
        let at = said.clone().unwrap_or_else(|| place(root));
        let mut chosen = found_at(model, &at, root, *runner);
        chosen.implicit = said.is_none();
        return Some((*runner, chosen));
    };
    let runner = named(model, language, kind, tool)?;
    Some((runner, started(model, tool, root, runner)))
}

/// The tool that a language's file names for `kind`. A name that can't do it is a fault.
pub(crate) fn named(
    model: &mut Model<'_>,
    language: Language,
    kind: Kind,
    tool: &Sourced<Tool>,
) -> Option<Runner> {
    let known = known(language, kind);
    let name = tool.value.name();
    let found = known.iter().find(|(word, _)| *word == name);
    if found.is_none() {
        let words: Vec<_> = known.iter().map(|(word, _)| *word).collect();
        let why = match words.is_empty() {
            true => super::wish::not_built(language, kind),
            false => format!(
                "{name} can't {} {}; it uses {}",
                verb(kind),
                language.word(),
                words.join(" or ")
            ),
        };
        model.fault(tool, why);
    }
    found.map(|(_, runner)| *runner)
}

const fn verb(kind: Kind) -> &'static str {
    match kind {
        Kind::Lint => "lint",
        Kind::Format => "format",
        Kind::Typecheck => "type-check",
    }
}

/// The program in the project's own packages.
fn found_at(model: &Model<'_>, at: &Place, root: &Text, runner: Runner) -> Chosen {
    let program = runner.tool().filter(|tool| !tool.rust());
    let program = program.and_then(|tool| model.facts.program(&root.value, tool.executable()));
    Chosen {
        executable: program.map(|path| placed(at, path)),
        ..Chosen::default()
    }
}

fn started(model: &Model<'_>, tool: &Sourced<Tool>, root: &Text, runner: Runner) -> Chosen {
    let version = tool.value.version();
    let version = version.map(|version| placed(tool, version.to_owned()));
    let run = match &tool.value {
        Tool::Table(table) => table.run.as_ref(),
        Tool::Word(_) => None,
    };
    let Some(run) = run else {
        return Chosen {
            version,
            ..found_at(model, &place(tool), root, runner)
        };
    };
    // fastgate writes the tool's own name behind the words that lead to it.
    let mut words = run.value.clone();
    let last = words.pop().unwrap_or_default();
    Chosen {
        implicit: false,
        version,
        executable: last.contains('/').then(|| placed(run, last)),
        launcher: words.into_iter().map(|word| placed(run, word)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::seen_from;

    #[test]
    fn a_program_is_the_same_one_from_another_folder() {
        for (to, from, path, seen) in [
            ("apps/web", "", "bin/tsc", "../../bin/tsc"),
            ("apps/web", "apps", "../bin/tsc", "../../bin/tsc"),
            ("apps/web", "apps/web/sub", "../../bin/tsc", "../bin/tsc"),
            ("apps", "apps/web", "./tsc", "./web/tsc"),
            ("web", "", "web/tsc", "./tsc"),
            ("web/a", "web", "../../bin/tsc", "../../../bin/tsc"),
        ] {
            assert_eq!(seen_from(to, from, path), seen, "{path} of {from} in {to}");
        }
    }
}
