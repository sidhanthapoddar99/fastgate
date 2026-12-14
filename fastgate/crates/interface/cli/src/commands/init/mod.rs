//! Write a project's first config from its manifests, and check it.

#[cfg(test)]
mod tests;

use super::check;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE};
use fastgate_workspace::git::Repo;
use fastgate_workspace::init::{self, Found};
use serde_json::{Value, json};
use std::io;
use std::path::Path;

pub(crate) const SPEC: Spec = Spec {
    name: "init",
    group: Group::Setup,
    command,
    run,
    docs: &[Doc {
        path: "init",
        examples: &[
            Example {
                run: "fastgate init",
                does: "Write fastgate.toml in the current folder, the project's root, and check it",
            },
            Example {
                run: "fastgate init --print",
                does: "Print the config and write no file",
            },
        ],
        failing: &[Example {
            run: "fastgate init",
            does: "Exit 2: fastgate.toml already exists",
        }],
        related: &["check", "plan", "run"],
        exit_codes: &[
            (0, "a new config was written, or printed"),
            (
                2,
                "the file exists, the folder is in no git work tree, or no manifest proves a test",
            ),
            (3, "the file could not be written, or git failed"),
        ],
        schema: Some(include_str!("../../../../../../schemas/commands/init.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("init")
        .about("Write the project's first fastgate.toml from its manifests")
        .long_about(
            "Write the smallest fastgate.toml that runs the project's tests. Run it at the \
             project's root. It reads the files git lists and their manifests, for Rust, Go, \
             pytest, Vitest, Jest, Bun, CMake and .NET, and starts none of their tools. What the \
             manifests do not prove is left out and named. An existing file is never replaced. To \
             change an answer, edit the file.",
        )
        .arg(
            Arg::new("print")
                .long("print")
                .action(ArgAction::SetTrue)
                .help("Print the config to the terminal and write no file"),
        )
}

fn run(_ctx: &Ctx, matches: &ArgMatches) -> Result<Outcome, Failure> {
    let root = std::env::current_dir().map_err(|e| {
        Diagnostic::error(
            &codes::cli::CURRENT_DIR,
            format!("cannot read the current folder: {e}"),
        )
    })?;
    let path = root.join(PROJECT_FILE);
    let print = matches.get_flag("print");
    if !print {
        verify_absent(&path)?;
    }
    let mut files = Repo::open(&root)?.files()?;
    let found = init::scan(&root, &files);
    let outcome = described(&found);
    if found.targets.is_empty() {
        let why = "no manifest here proves a test, so there is no target to write";
        let mut nothing = Diagnostic::error(&codes::config::BAD_VALUE, why)
            .at(Location::file(&root))
            .next("fastgate help config-files");
        nothing.notes = found.left_out.iter().map(init::LeftOut::line).collect();
        return Ok(outcome.field("path", Value::Null).diagnostic(nothing));
    }
    let text = found.config();
    if print {
        return Ok(outcome.text(text).field("path", Value::Null));
    }
    let Some(shown) = path.to_str() else {
        let why = "the project path cannot be written as UTF-8";
        let refused = Diagnostic::error(&codes::config::UNREADABLE, why);
        return Err(refused.at(Location::file(&path)).into());
    };
    let written = publish(&path, &text)?;
    // The file counts as listed from here on, as it will once it is added.
    files.push(PROJECT_FILE.to_owned());
    files.sort_unstable();
    files.dedup();
    let loaded =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(path.clone())))
            .map_err(Failure)?;
    let tree = selection::tree_with_tracked(&loaded, &loaded.compiled, &files);
    let (diagnostics, hints) = check::findings(&loaded, unflushed(written, &path), tree, &files);
    Ok(outcome
        .text(summary(&found, shown, &diagnostics, &hints))
        .field("path", shown)
        .field("hints", hints)
        .diagnostics(diagnostics)
        .next("git add fastgate.toml")
        .next("fastgate run"))
}

/// What was found, as the document's fields.
fn described(found: &Found) -> Outcome {
    let left_out = |left: &init::LeftOut| json!({ "at": left.at, "why": left.why });
    let left_out: Vec<_> = found.left_out.iter().map(left_out).collect();
    let names: Vec<_> = found.targets.iter().map(|target| &target.name).collect();
    Outcome::new()
        .field("targets", names)
        .field("left_out", left_out)
        .field("config", found.config())
}

/// What a person must know about the file, and cannot see in it.
const ADVICE: &str = "\
With `--changed`, an edit that a target `owns` runs that target and what it `reaches`, and no other.
Give a target that reads those files a `reads`. No lint or typecheck unit is written, so
`fastgate gate` proves the tests alone.";

fn summary(found: &Found, path: &str, diagnostics: &[Diagnostic], hints: &[String]) -> String {
    let mut lines = vec![format!("Wrote {path}")];
    for target in &found.targets {
        lines.push(format!("  {} from {}", target.name, target.source));
    }
    for left in &found.left_out {
        lines.push(format!("left out: {}", left.line()));
    }
    lines.push(ADVICE.into());
    lines.extend(hints.iter().map(|hint| format!("hint: {hint}")));
    lines.push(match diagnostics.len() {
        0 => "check: no errors\n".into(),
        n => format!("check: {n} to read, below\n"),
    });
    lines.join("\n")
}

fn verify_absent(path: &Path) -> Result<(), Failure> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(exists(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Diagnostic::io(&codes::config::UNREADABLE, path, "read", &e).into()),
    }
}

fn exists(path: &Path) -> Failure {
    Diagnostic::error(
        &codes::config::BAD_VALUE,
        format!("{} already exists", path.display()),
    )
    .at(Location::file(path))
    .next("fastgate check")
    .into()
}

fn publish(path: &Path, text: &str) -> Result<Written, Failure> {
    match atomic::create_new(path, text.as_bytes()) {
        Ok((true, written)) => Ok(written),
        Ok((false, _)) => Err(exists(path)),
        Err(_) if std::fs::symlink_metadata(path).is_ok() => Err(exists(path)),
        Err(d) => Err(d.into()),
    }
}

fn unflushed(written: Written, path: &Path) -> Vec<Diagnostic> {
    let Written::DurabilityUnknown(e) = written else {
        return Vec::new();
    };
    let why = format!("the config was written, but its directory could not be flushed: {e}");
    vec![Diagnostic::warning(&codes::home::HOME_IO, why).at(Location::file(path))]
}
