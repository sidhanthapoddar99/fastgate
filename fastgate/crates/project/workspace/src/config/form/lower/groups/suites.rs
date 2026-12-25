//! The groups whose tests one tool runs: pytest, Vitest, Jest, Bun, `go test`, CTest and
//! `dotnet test`.

use super::At;
use super::files::{self, Files};
use crate::config::form::facts::Brings;
use crate::config::form::keys::boundary::TestTool;
use crate::config::form::keys::language::Tool;
use crate::config::form::keys::words::Language;
use crate::config::form::lower::Model;
use crate::config::form::lower::groups::first;
use crate::config::form::lower::lane::Usual;
use crate::config::form::lower::out::{Out, place, placed};
use crate::config::keys::target::Runner;
use crate::init::tree::within;

/// The tool's tests under `at.root`, or whether there are none.
fn files(model: &Model<'_>, at: &At<'_>, runner: Runner, out: &mut Out) -> bool {
    match files::of(model.facts, at, runner) {
        Files::None => return false,
        Files::Whole => {}
        Files::Named(names) => out.list(&["paths"], &names),
    }
    true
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

pub(crate) fn python(model: &mut Model<'_>, at: &At<'_>, out: &mut Out) -> bool {
    let usual = Usual::of(&model.form.languages, Language::Python);
    let known = at.written || usual.tools.test.is_some();
    if !known && model.facts.brings(&at.root.value, Runner::Pytest) == Brings::No {
        return false;
    }
    if !files(model, at, Runner::Pytest, out) {
        return false;
    }
    suite(model, at, Runner::Pytest, out);
    at.cwd(out);
    let split = &model.form.languages.python.split;
    out.set(&["split"], first([&at.group.value.split, split]));
    if let Some(tool) = &usual.tools.test {
        started(model, tool, "pytest");
    }
    true
}

/// A way to start pytest or a web tool of the project's own.
fn started(model: &mut Model<'_>, tool: &crate::config::de::Sourced<Tool>, usual: &str) {
    if tool.value.name() != usual {
        let why = format!("the tests of this language run with {usual}");
        model.fault(tool, why);
    }
    if tool.value.version().is_some() || matches!(&tool.value, Tool::Table(t) if t.run.is_some()) {
        model.later(tool, "a version or a `run` of the test tool");
    }
}

pub(crate) fn web(model: &mut Model<'_>, at: &At<'_>, language: Language, out: &mut Out) -> bool {
    let usual = Usual::of(&model.form.languages, language);
    let Some(runner) = web_tool(model, at, &usual) else {
        if at.written {
            let why = "no test tool found; name it in `tools: { test: vitest }` of the language";
            model.fault(at.group, why);
        }
        return at.written;
    };
    if !files(model, at, runner, out) {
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
    let all = [Runner::Vitest, Runner::Jest, Runner::Bun];
    if let Some(tool) = &usual.tools.test {
        let known = all.into_iter().find(|one| one.name() == tool.value.name());
        match known {
            Some(runner) => started(model, tool, runner.name()),
            None => model.fault(tool, "the tests run with `vitest`, `jest` or `bun`"),
        }
        return known;
    }
    let has = |one: &Runner| model.facts.brings(&at.root.value, *one) == Brings::Yes;
    all.into_iter().find(has)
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
    let bases = &at.lane.globs.bases;
    if bases.iter().any(|base| within(root, base)) {
        return Vec::new();
    }
    let inside = bases.iter().filter(|base| within(base, root));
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
    let build_type = first([&at.group.value.build_type, &c.build_type]);
    out.set(&["profile"], build_type);
    out.set(&["share-compiles"], c.share_compiles.as_ref());
    let boundary = at.lane.boundary().reads.iter().flatten();
    let own = boundary.chain(&at.group.value.reads);
    let own = own.chain(&at.group.value.looks);
    let reads = own.chain(&c.configure.reads).chain(&c.configure.looks);
    out.list(&["reads"], &reads.cloned().collect::<Vec<_>>());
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
