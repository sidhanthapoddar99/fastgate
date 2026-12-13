//! Resolve configured lint, format and typecheck targets into native units.

use super::join::Resolver;
use super::runs::timeout_of;
use crate::check::{ClippyOptions, Tool, Unit, paths::normalize};
use crate::config::de::Sourced;
use crate::config::keys::target::{Rung, TargetDef};
use fastgate_diag::{Diagnostic, codes};
use std::num::NonZeroU32;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub unit: Unit,
    pub timeout: Duration,
    /// Optional ceiling on the tool's thread parallelism (never enters the pass key).
    pub threads: Option<NonZeroU32>,
}

pub(super) fn resolve(
    name: &str,
    at: &Sourced<TargetDef>,
    tool: Tool,
    resolver: &Resolver,
    faults: &mut Vec<Diagnostic>,
) -> Option<Check> {
    let before = faults.len();
    let target = &at.value;
    let rung = match tool {
        Tool::Ruff | Tool::Oxlint | Tool::Clippy => Rung::Lint,
        Tool::Oxfmt | Tool::Rustfmt => Rung::Format,
        Tool::Mypy | Tool::Ty | Tool::Tsc => Rung::Typecheck,
    };
    if target.rung != rung && !(tool == Tool::Clippy && target.rung == Rung::Typecheck) {
        faults.push(at.diagnostic(
            &codes::lint::BAD_UNIT,
            format!(
                "unit `{name}` must use the {:?} rung for {}",
                rung,
                tool.name()
            ),
        ));
    }
    refuse_unread_settings(at, tool, faults);
    let clippy = if tool == Tool::Clippy {
        ClippyOptions {
            all_targets: resolver.rust_clippy_all_targets(target.rung),
            no_deps: resolver.rust_clippy_no_deps(target.rung),
        }
    } else {
        ClippyOptions::default()
    };
    let threads = resolver.target_threads(name, target.runner, target.rung);
    let mut unit = Unit {
        name: name.to_owned(),
        tool,
        root: optional(&target.root).unwrap_or_default(),
        paths: words(&target.paths),
        launcher: words(&target.launcher),
        executable: optional(&target.executable),
        version: optional(&target.version).unwrap_or_default(),
        project_file: optional(&target.project_file),
        args: words(&target.args),
        clippy,
        incremental: tool == Tool::Mypy && resolver.mypy_incremental(),
    };
    for invalid in unit.validate() {
        let diagnostic = format!("unit `{name}`: {}", invalid.reason);
        faults.push(match source(target, invalid.key) {
            Some(source) => source.diagnostic(&codes::lint::BAD_UNIT, diagnostic),
            None => at.diagnostic(&codes::lint::BAD_UNIT, diagnostic),
        });
    }
    let timeout = timeout_of(target.timeout.as_ref(), faults);
    if before != faults.len() {
        return None;
    }
    unit.root = normalize(&unit.root).expect("validated unit root");
    unit.project_file = unit
        .project_file
        .map(|file| normalize(&file).expect("validated project file"));
    Some(Check {
        unit,
        timeout,
        threads,
    })
}

fn optional(value: &Option<Sourced<String>>) -> Option<String> {
    value.as_ref().map(|value| value.value.clone())
}

fn words(values: &[Sourced<String>]) -> Vec<String> {
    values.iter().map(|value| value.value.clone()).collect()
}

fn source<'a>(def: &'a TargetDef, key: &str) -> Option<&'a Sourced<String>> {
    match key {
        "root" => def.root.as_ref(),
        "paths" => def.paths.first(),
        "launcher" => def.launcher.first(),
        "executable" => def.executable.as_ref(),
        "version" => def.version.as_ref(),
        "project-file" => def.project_file.as_ref(),
        "args" => def.args.first(),
        _ => None,
    }
}

pub(super) fn keys(def: &TargetDef) -> [(&'static str, bool); 7] {
    [
        ("root", def.root.is_some()),
        ("paths", !def.paths.is_empty()),
        ("launcher", !def.launcher.is_empty()),
        ("executable", def.executable.is_some()),
        ("version", def.version.is_some()),
        ("project-file", def.project_file.is_some()),
        ("args", !def.args.is_empty()),
    ]
}

fn refuse_unread_settings(at: &Sourced<TargetDef>, tool: Tool, faults: &mut Vec<Diagnostic>) {
    let def = &at.value;
    let keys = [
        ("command", def.command.is_some()),
        ("per-file", def.per_file.is_some()),
        ("junit", def.junit.is_some()),
        ("manifest", def.manifest.is_some()),
        ("packages", !def.packages.is_empty()),
        ("trimpath", def.trimpath.is_some()),
        ("features", !def.features.is_empty()),
        ("filter", def.filter.is_some()),
        ("run-ignored", def.run_ignored.is_some()),
        ("target-dir", def.target_dir.is_some()),
        ("wrap", def.wrap.is_some()),
        ("case-wrap", def.case_wrap.is_some()),
        ("env", !def.env.is_empty()),
        ("budget", def.budget.is_some()),
        ("needs", !def.needs.is_empty()),
        ("parts", def.parts.is_some()),
        ("threads", def.threads.is_some()),
        ("lib", def.lib.is_some()),
        ("bins", def.bins.is_some()),
        ("tests", def.tests.is_some()),
        ("test", !def.test.is_empty()),
        ("doc", def.doc.is_some()),
        ("profile", def.profile.is_some()),
    ];
    for (key, _) in keys.into_iter().filter(|(_, set)| *set) {
        let mut fault = at.diagnostic(
            &codes::run::FOREIGN_KEY,
            format!("`{key}` is not read by `runner = \"{}\"`", tool.name()),
        );
        if let Some(place) = &mut fault.location {
            place.key = Some(format!("{}.{key}", at.key));
        }
        faults.push(fault);
    }
}
