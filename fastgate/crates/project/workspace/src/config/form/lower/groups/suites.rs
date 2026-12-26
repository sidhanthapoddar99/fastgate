//! The groups whose tests one tool runs: pytest, Vitest, Jest, Bun, `go test`, CTest and
//! `dotnet test`.

use super::At;
use super::files::{self, Files};
use super::scope;
use crate::config::de::Sourced;
use crate::config::form::facts::{Brings, Unread};
use crate::config::form::keys::boundary::TestTool;
use crate::config::form::keys::language::Tool;
use crate::config::form::keys::words::{Language, Text, Texts};
use crate::config::form::lower::Model;
use crate::config::form::lower::groups::first;
use crate::config::form::lower::lane::{Lane, Usual};
use crate::config::form::lower::out::{Out, place, placed};
use crate::config::keys::target::Runner;
use crate::init::tree::{folder, join, upward, within};

const WEB: [Runner; 3] = [Runner::Vitest, Runner::Jest, Runner::Bun];

/// Whether the project in `root` shows which tool runs its tests. For Rust it is a package of the
/// boundary, and the languages with one tool that finds everything itself always have it.
pub(super) fn has_tool(
    model: &Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    root: &Text,
) -> bool {
    let brings = |tool: &Runner| model.facts.brings(&root.value, *tool) == Brings::Yes;
    let named = || {
        Usual::of(&model.form.languages, language)
            .tools
            .test
            .is_some()
    };
    match language {
        Language::Rust => !model
            .facts
            .cargo_packages(&root.value, &lane.globs)
            .is_empty(),
        Language::Python => brings(&Runner::Pytest) || named(),
        Language::TypeScript | Language::JavaScript => WEB.iter().any(brings) || named(),
        Language::Go | Language::C | Language::CSharp => true,
    }
}

/// The tool's tests under `at.root`, by the names that it gets, or `None` when there are none. The
/// list is empty for all that the tool finds itself.
fn files(model: &mut Model<'_>, at: &At<'_>, runner: Runner, out: &mut Out) -> Option<Texts> {
    scope::strays(model, at);
    match files::of(model.facts, at, runner) {
        Files::None => return None,
        Files::Whole => {}
        Files::Named(names) => {
            out.list(&["paths"], &names);
            return Some(names);
        }
        Files::Unread(glob, Unread { file, key, plain }) => {
            let why = format!(
                "`{}` asks for a list of the test files, and only the test tool can read their \
                 names in `{key}` of `{file}`. Write `{plain}` there as a plain list of globs, \
                 or only folders here",
                glob.value
            );
            model.fault(&glob, why);
        }
    }
    Some(Vec::new())
}

/// Where pytest begins to look for its settings: the folder that holds all the files and folders
/// that it gets, or the one where it starts.
fn first_folder(at: &At<'_>, names: &[Text]) -> String {
    let start = &at.folder().value;
    let named = names.iter().map(|name| {
        let path = join(start, &name.value);
        match path.ends_with(".py") {
            true => folder(&path).to_owned(),
            false => path,
        }
    });
    let shared = |one: String, next: String| {
        let mut above = upward(&one);
        above
            .find(|above| within(&next, above))
            .unwrap_or_default()
            .to_owned()
    };
    named.reduce(shared).unwrap_or_else(|| start.clone())
}

/// What the tests of every one of these tools have.
fn suite(model: &mut Model<'_>, at: &At<'_>, runner: Runner, out: &mut Out) {
    out.word(&["runner"], &at.place(), runner.name());
    at.flags(model, out);
    let group = &at.group.value;
    if let Some(one) = group.only.first().or(group.except.first()) {
        model.later(one, "a choice of tests by their names for this tool");
    }
}

/// pytest is the one tool of the language, so a test file is enough, wherever the project names it.
pub(crate) fn python(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    let usual = Usual::of(&model.form.languages, Language::Python);
    let Some(names) = files(model, at, Runner::Pytest, out) else {
        return false;
    };
    let added = model.facts.pytest_adds(&first_folder(at, &names));
    let added = added.iter().map(|word| placed(&at.place(), word.clone()));
    out.list(&["settings-args"], &added.collect::<Vec<_>>());
    suite(model, at, Runner::Pytest, out);
    at.cwd(out);
    let split = &model.form.languages.python.split;
    out.set(&["split"], first([&at.group.value.split, split]));
    if let Some(tool) = &usual.tools.test {
        test_tool(model, Language::Python, tool);
    }
    true
}

/// The test tool that a language's file names.
pub(crate) fn test_tool(
    model: &mut Model<'_>,
    language: Language,
    tool: &Sourced<Tool>,
) -> Option<Runner> {
    let all: &[Runner] = match language {
        Language::Python => &[Runner::Pytest],
        _ => &WEB,
    };
    let known = all.iter().find(|one| one.name() == tool.value.name());
    if known.is_none() {
        let words: Vec<_> = all.iter().map(|one| format!("`{}`", one.name())).collect();
        model.fault(
            tool,
            format!("the tests of this language run with {}", words.join(" or ")),
        );
    }
    if tool.value.version().is_some() || matches!(&tool.value, Tool::Table(t) if t.run.is_some()) {
        model.later(tool, "a version or a `run` of the test tool");
    }
    known.copied()
}

pub(crate) fn web(model: &mut Model<'_>, at: &At<'_>, language: Language, out: &mut Out) -> bool {
    let usual = Usual::of(&model.form.languages, language);
    let Some(runner) = web_tool(model, at, &usual) else {
        // A tool that can't run them has its own fault.
        if at.group.value.tool.is_none() && usual.tools.test.is_none() {
            let why = "no test tool found; name it in `tools: { test: vitest }` of the language";
            model.fault(at.group, why);
        }
        return true;
    };
    if files(model, at, runner, out).is_none() {
        return false;
    }
    suite(model, at, runner, out);
    at.cwd(out);
    let group = &at.group.value;
    match runner {
        Runner::Vitest => out.set(&["runtime"], first([&group.runtime, &usual.runtime])),
        Runner::Bun => {
            out.set(&["bunfig"], first([&group.bunfig, &usual.bunfig]));
            out.set(&["isolate"], first([&group.isolate, &usual.isolate]));
        }
        _ => {}
    }
    true
}

/// The group's tool, the one of the language's file, or the one that the project has.
fn web_tool(model: &mut Model<'_>, at: &At<'_>, usual: &Usual) -> Option<Runner> {
    if let Some(tool) = &at.group.value.tool {
        return match tool.value {
            TestTool::Vitest => Some(Runner::Vitest),
            TestTool::Jest => Some(Runner::Jest),
            TestTool::Bun => Some(Runner::Bun),
            TestTool::Pytest => {
                model.fault(
                    tool,
                    "pytest runs Python; here it is `vitest`, `jest` or `bun`",
                );
                None
            }
        };
    }
    if let Some(tool) = &usual.tools.test {
        return test_tool(model, Language::TypeScript, tool);
    }
    // Where the tests run says more than where the boundary's code is.
    let has = |folder: &Text, one: Runner| model.facts.brings(&folder.value, one) == Brings::Yes;
    let mut found = [at.folder(), at.root].into_iter();
    found.find_map(|folder| WEB.into_iter().find(|one| has(folder, *one)))
}

pub(crate) fn go(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    let group = &at.group.value;
    out.word(&["runner"], &at.place(), Runner::Go.name());
    at.cwd(out);
    let packages = if group.packages.is_empty() {
        go_folders(at)
    } else {
        group.packages.clone()
    };
    out.list(&["packages"], &packages);
    out.set(&["trimpath"], model.form.languages.go.trimpath.as_ref());
    let choice = group.only.first().or(group.except.first());
    if let Some(one) = choice.or(group.flags.first()) {
        model.later(one, "`only`, `except` or `flags` for Go tests");
    }
    true
}

/// The boundary's folders inside the module, as `go test` takes them. Empty for the whole module.
fn go_folders(at: &At<'_>) -> Vec<crate::config::form::keys::words::Text> {
    let root = at.root.value.as_str();
    let bases = at.lane.globs.bases.iter().map(|base| base.path.as_str());
    let bases: Vec<&str> = bases.collect();
    if bases.iter().any(|base| within(root, base)) {
        return Vec::new();
    }
    let outer = |base: &&&str| {
        bases
            .iter()
            .all(|other| other == *base || !within(base, other))
    };
    let inside = bases.iter().filter(|base| within(base, root)).filter(outer);
    let inside = inside.map(|base| {
        let below = base[root.len()..].trim_start_matches('/');
        placed(&at.place(), format!("./{below}/..."))
    });
    inside.collect()
}

pub(crate) fn c(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    suite(model, at, Runner::Cmake, out);
    if !at.root.value.is_empty() {
        out.set(&["source"], Some(at.root));
    }
    let c = &model.form.languages.c;
    out.set(&["preset"], c.preset.as_ref());
    out.list(&["configure"], &c.configure.flags);
    out.list(&["configure-reads"], &c.configure.reads);
    out.list(&["configure-looks"], &c.configure.looks);
    let build_type = first([&at.group.value.build_type, &c.build_type]);
    out.set(&["profile"], build_type);
    out.set(&["share-compiles"], c.share_compiles.as_ref());
    let boundary = at.lane.boundary().reads.iter().flatten();
    let reads = boundary
        .chain(&at.group.value.reads)
        .chain(&c.configure.reads);
    out.list(&["reads"], &reads.cloned().collect::<Vec<_>>());
    out.list(&["looks"], &at.group.value.looks);
    if let Some(readers) = &at.group.value.data_readers {
        out.lists(&["data-readers"], &readers.value);
    }
    if let Some(root) = &at.group.value.root {
        model.later(root, "`root` of a group of C tests");
    }
    true
}

pub(crate) fn csharp(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    suite(model, at, Runner::Dotnet, out);
    at.cwd(out);
    let group = &at.group.value;
    out.set(&["project-file"], group.project.as_ref());
    let build_type = &model.form.languages.csharp.build_type;
    out.set(&["profile"], first([&group.build_type, build_type]));
    if let Some(tool) = &group.tool {
        model.fault(&place(tool), "C# tests run with `dotnet test`");
    }
    true
}
