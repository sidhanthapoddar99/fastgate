//! Check the project's own rules, or explain them before a file is written.

mod report;

pub(super) use report::judge;

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Project, Spec};
use clap::{Arg, ArgMatches, Command};
use fastgate_base::path::checkout_label;
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use fastgate_slop::project_rules;
use fastgate_workspace::config::{InspectLevel, ProjectRules};
use fastgate_workspace::git::Repo;
use serde_json::json;
use std::fmt::Write;

pub(crate) const SPEC: Spec = Spec {
    name: "inspect",
    group: Group::Checks,
    project: Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "inspect",
        examples: &[
            Example {
                run: "fastgate inspect",
                does: "Check the whole project, including untracked files",
            },
            Example {
                run: "fastgate inspect --rules src/lib.rs",
                does: "See which rules apply before writing a file",
            },
            Example {
                run: "fastgate inspect --config .fastgate/fastgate.yaml \
                      --case-limit 1m --limit 30m",
                does: "Check the project with a named configuration",
            },
        ],
        failing: &[Example {
            run: "fastgate inspect --rules ../outside",
            does: "Exit 2: the path must be inside the project",
        }],
        related: &["run", "config schema", "explain"],
        exit_codes: &[
            (0, "no findings or hints only"),
            (
                1,
                "a rule matches nothing or a check set to fail found a violation",
            ),
            (2, "invalid arguments or project configuration"),
            (3, "the inspection could not finish"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/inspect.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("inspect")
        .about("Check the whole project against .fastgate/rules/*.yaml")
        .long_about(
            "Check every rule in .fastgate/rules/*.yaml on the current checkout. \
             Findings are hints unless the rule sets `level: fail`. A rule that matches \
             nothing always fails. Use `except` with a reason to leave a path out.",
        )
        .args(load_args())
        .arg(
            Arg::new("rules")
                .long("rules")
                .value_name("PATH")
                .help("Explain the rules for a project-relative path without running checks"),
        )
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(args)?;
    let rules = &loaded.config.project_rules;
    let outcome = if let Some(path) = args.get_one::<String>("rules") {
        explain(rules, path, ctx.json)?
    } else {
        let result = if rules.is_empty() {
            project_rules::Report::default()
        } else {
            project_rules::check(&Repo::open_kept(&loaded.root)?, rules)?
        };
        report::show(result, args, ctx.json)
    };
    Ok(outcome.diagnostics(loaded.warnings))
}

const EMPTY: &str = "No project rules. Add one in .fastgate/rules/<name>.yaml.";

/// Explain a proposed path from the rule definitions alone.
fn explain(rules: &ProjectRules, path: &str, json: bool) -> Result<Outcome, Failure> {
    let path = path.strip_prefix("./").unwrap_or(path);
    if !checkout_label(path.strip_suffix('/').unwrap_or(path)) {
        let fault = Diagnostic::error(&USAGE, "give --rules a project-relative path");
        return Err(fault.next("fastgate inspect --help").into());
    }
    let hits = project_rules::applicable(rules, path)?;
    let mut rows = Vec::new();
    let mut out = String::new();
    for (name, exception) in hits {
        let rule = &rules[name];
        if json {
            rows.push(json!({
                "name": name, "level": rule.level, "why": rule.why,
                "instead": rule.instead, "exception": exception,
            }));
            continue;
        }
        let level = level_word(rule.level);
        let _ = writeln!(out, "{name} [{level}]  {}", rule.why);
        if let Some(instead) = &rule.instead {
            let _ = writeln!(out, "  Instead, {instead}");
        }
        if let Some(reason) = exception {
            let _ = writeln!(out, "  Exception for {path} — {reason}");
        }
    }
    if json {
        return Ok(Outcome::new().field("path", path).field("rules", rows));
    }
    if rules.is_empty() {
        out.push_str(EMPTY);
    } else if out.is_empty() {
        let _ = writeln!(out, "No project rules apply to {path}.");
    }
    Ok(Outcome::new().text(plain(&out)))
}

fn level_word(level: InspectLevel) -> &'static str {
    match level {
        InspectLevel::Hint => "hint",
        InspectLevel::Fail => "fail",
    }
}

fn plain(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        fastgate_base::plain::line(line, &mut out);
        out.push('\n');
    }
    out
}
