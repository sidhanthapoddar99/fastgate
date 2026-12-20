//! Resolve configured lint, format and typecheck targets into native units.

use super::join::Resolver;
use super::runs::{foreign_keys, timeout_of};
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
        Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::BunCheck => Rung::Typecheck,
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
    foreign_keys(at, faults);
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
        incremental: match tool {
            Tool::Mypy => resolver.mypy_incremental(),
            // A gate turns it off, so each gate pass has a full check behind it.
            Tool::BunCheck => true,
            _ => false,
        },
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
