//! `tools:` of a language: which tool, which version, and how it starts when fastgate can't find
//! it by itself.

use crate::config::de::Sourced;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::languages::Languages;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::Plan;
use crate::config::migrate::form::plan::role::{language, tool};

/// One old target that starts a tool with a choice.
struct Start<'a> {
    name: &'a str,
    target: &'a Sourced<TargetDef>,
    value: Yaml,
}

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>, languages: &mut Languages) {
    for of in [Language::Python, Language::TypeScript] {
        for key in ["lint", "format", "typecheck", "test"] {
            let starts = starts(draft, plan, of, key);
            pick(draft, languages, (of, key), &starts);
        }
    }
    let rust = plan
        .units
        .iter()
        .filter(|unit| unit.language == Language::Rust);
    for unit in rust {
        let text = "goes: the project's Rust toolchain fixes the version of clippy and rustfmt";
        draft.note_at(NoteKind::Dropped, &["target", unit.name, "version"], text);
        for key in ["launcher", "executable"] {
            let text =
                "goes: clippy and rustfmt start through Cargo; `checks.wrap` stands before it";
            draft.note_at(NoteKind::ByHand, &["target", unit.name, key], text);
        }
    }
}

fn starts<'a>(draft: &Draft<'a>, plan: &Plan<'a>, of: Language, key: &str) -> Vec<Start<'a>> {
    let checker = draft
        .old
        .project
        .typescript
        .typecheck
        .checker
        .as_ref()
        .map(|c| c.value);
    let start = |name: &'a str, target: &'a Sourced<TargetDef>| Start {
        name,
        target,
        value: value(tool(target.value.runner, checker), &target.value),
    };
    if key == "test" {
        let members = plan
            .boundaries
            .iter()
            .flat_map(|boundary| &boundary.members);
        let suites = members.filter(|m| !m.custom && language(m.target.value.runner) == Some(of));
        return suites
            .map(|member| start(member.old, member.target))
            .collect();
    }
    let units = plan.units.iter();
    let units = units.filter(|unit| unit.language == of && unit.kind.key() == key);
    units.map(|unit| start(unit.name, unit.target)).collect()
}

/// `ruff@0.14.1`, or the long form when it starts in a way of its own.
fn value(tool: &str, def: &TargetDef) -> Yaml {
    let mut run: Vec<String> = def.launcher.iter().map(|word| word.value.clone()).collect();
    if def.runner == Runner::Pytest {
        // Its `executable` was the Python that runs it.
        let python = def.executable.iter().map(|python| python.value.clone());
        let own = python.filter(|python| !python.contains(".venv/bin/python"));
        run.extend(own.flat_map(|python| [python, "-m".to_owned(), "pytest".to_owned()]));
    } else if let Some(executable) = def
        .executable
        .as_ref()
        .filter(|own| !found(&own.value, tool))
    {
        run.push(executable.value.clone());
    } else if !run.is_empty() && !run.iter().any(|word| word == "{args}") {
        run.push(tool.to_owned());
    }
    let version = def.version.as_ref().map(|version| version.value.clone());
    if run.is_empty() {
        return match version {
            Some(version) => format!("{tool}@{version}").into(),
            None => tool.into(),
        };
    }
    let mut map = Map::lines();
    map.put("name", tool);
    if let Some(version) = version {
        map.put("version", version);
    }
    map.put("run", Yaml::Words(run));
    map.into()
}

/// Whether fastgate finds the program without being told.
fn found(executable: &str, tool: &str) -> bool {
    let (folder, name) = executable.rsplit_once('/').unwrap_or(("", executable));
    let own =
        folder.is_empty() || folder.ends_with("node_modules/.bin") || folder.ends_with(".venv/bin");
    own && name == tool
}

/// The value that the most targets have. Each of the others is named.
fn pick(
    draft: &mut Draft<'_>,
    languages: &mut Languages,
    (of, key): (Language, &str),
    starts: &[Start<'_>],
) {
    let count = |value: &Yaml| {
        starts
            .iter()
            .filter(|start| start.value.same(value))
            .count()
    };
    let Some(best) = starts.iter().rev().max_by_key(|start| count(&start.value)) else {
        return;
    };
    let best = best.value.clone();
    // Pytest is Python's only test tool, so its bare name says nothing.
    if !(of == Language::Python && key == "test" && best.same(&"pytest".into())) {
        languages.tool(of, key, best.clone());
    }
    for start in starts.iter().filter(|start| !start.value.same(&best)) {
        if key == "test" && bare(&start.value) {
            continue;
        }
        let text = format!(
            "one project has one `tools.{key}` for {}: {} is written, and `{}` had {}",
            of.word(),
            shown(&best),
            start.name,
            shown(&start.value)
        );
        draft.note(NoteKind::ByHand, &start.target.source, text);
    }
}

/// A tool by its name alone: a group of tests can say it with `tool`.
fn bare(value: &Yaml) -> bool {
    matches!(value, Yaml::Text(text) if !text.contains('@'))
}

fn shown(value: &Yaml) -> String {
    match value {
        Yaml::Text(text) => format!("`{text}`"),
        other => format!("`{}`", other.plain()),
    }
}
