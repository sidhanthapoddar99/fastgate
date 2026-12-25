//! `fastgate config migrate`: turns the config of fastgate 0.8 into the YAML files of this one.

mod text;

use crate::commands::load_args::config_file_arg;
use crate::frame::spec::{Doc, Example, Exit, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::config_files::{OLD_MAIN, PROJECT};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::form::home::{old_alone, old_beside_new};
use fastgate_workspace::config::migrate::form::steps::{self, Compared, Moved, Step};
use fastgate_workspace::config::{CONFIG_DIR, Find, find};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) const MIGRATE: Doc = Doc {
    path: "config migrate",
    examples: &[
        Example {
            run: "fastgate config migrate",
            does: "Show every new file, and what could not be carried over; write nothing",
        },
        Example {
            run: "fastgate config migrate --write",
            does: "Write the new files. The old ones stay, and nothing reads them any more",
        },
        Example {
            run: "fastgate config migrate --remove-old",
            does: "Delete the old files, once the new ones load and Git holds the old ones",
        },
    ],
    failing: &[
        Example {
            run: "fastgate config migrate --global --check",
            does: "Exit 1: this computer's settings have only the old file",
        },
        Example {
            run: "fastgate config migrate --config missing.toml",
            does: "Exit 2: the named project file does not exist",
        },
        Example {
            run: "fastgate config migrate --global --remove-old",
            does: "Exit 2: this computer's old file stays, because fastgate 0.8 reads it",
        },
    ],
    related: &["config show", "config schema", "check"],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/config-migrate.json"
    )),
    ..Doc::EMPTY
};

/// The flags that each ask for another step.
const STEPS: [&str; 3] = ["write", "remove-old", "check"];

pub(super) fn command() -> Command {
    let flag = |name: &'static str, help: &'static str| {
        let others = STEPS.into_iter().filter(move |other| *other != name);
        let arg = Arg::new(name).long(name).action(ArgAction::SetTrue);
        arg.conflicts_with_all(others.collect::<Vec<_>>())
            .help(help)
    };
    Command::new("migrate")
        .about("Turn the config of fastgate 0.8 into the YAML files of this version")
        .long_about(
            "Turn the config of fastgate 0.8 into the YAML files of this version. Without a flag \
             it shows every new file and writes nothing. At the end it lists each old setting that \
             has no place in the new files, with its file and line and what to do about it. It \
             compares the checks of both sides, and writes nothing when one would get lost. No \
             file that a person made is written over. The way is: read what it shows, --write, \
             `fastgate check`, `fastgate gate --all`, --remove-old, and a commit.",
        )
        .arg(config_file_arg().help(
            "The old project file to read [default: the first fastgate.toml in this folder or \
             above, up to the checkout root]",
        ))
        .arg(
            Arg::new("global")
                .long("global")
                .visible_alias("home")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["config", "remove-old"])
                .help("Do it for the settings of this computer, ~/.fastgate/fastgate.toml")
                .long_help(
                    "Do it for the settings of this computer, ~/.fastgate/fastgate.toml. The old \
                     file stays as it is, because fastgate 0.8 reads it. Delete it when no \
                     project of this computer needs 0.8 any more.",
                ),
        )
        .arg(flag("write", "Write the new files; the old ones stay"))
        .arg(flag(
            "remove-old",
            "Delete the old files, once the new ones load and the old ones are committed",
        ))
        .arg(flag(
            "check",
            "Exit 1 while old files are there; write nothing",
        ))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let step = match (m.get_flag("write"), m.get_flag("remove-old")) {
        (true, _) => Step::Write,
        (_, true) => Step::RemoveOld,
        _ => Step::Show,
    };
    let global = m.get_flag("global");
    let (root, old) = match global {
        true => of_home(m)?,
        false => of_project(m)?,
    };
    if m.get_flag("check") {
        return Ok(checked(&root, &old, global));
    }
    if !old.has_main {
        let moved = Moved {
            root,
            old: old.files,
            ..Moved::default()
        };
        return Ok(outcome(&moved, step).text(text::nothing(&moved, global)));
    }
    let moved = match global {
        true => steps::home(&root, step),
        false => steps::project(&root, step),
    };
    let moved = moved.map_err(Failure)?;
    let mut diagnostics = moved.faults.clone();
    diagnostics.extend(moved.warnings.iter().cloned());
    let exit = if moved.faults.is_empty() {
        Exit::Passed
    } else {
        Exit::Failed
    };
    let text = text::of(&moved, step, global);
    Ok(outcome(&moved, step)
        .text(text)
        .diagnostics(diagnostics)
        .exit(exit))
}

/// The old files of a place, and whether the one that makes it a config is among them.
struct OldFiles {
    files: Vec<PathBuf>,
    has_main: bool,
}

fn of_project(m: &ArgMatches) -> Result<(PathBuf, OldFiles), Failure> {
    let which = match m.get_one::<PathBuf>("config") {
        Some(path) => Find::File(path.clone()),
        None => Find::Upward(std::env::current_dir().map_err(|e| {
            let why = format!("the current folder could not be read: {e}");
            Failure(vec![Diagnostic::error(&codes::cli::INTERNAL, why)])
        })?),
    };
    let root = steps::old_root(&which).map_err(Failure)?;
    let has_main = root.is_some();
    let root = match root {
        Some(root) => root,
        None => find(&which)?.0,
    };
    let files = steps::leftovers(&root);
    Ok((root, OldFiles { files, has_main }))
}

fn of_home(m: &ArgMatches) -> Result<(PathBuf, OldFiles), Failure> {
    let home = global_dir(m)?;
    // Beside the new file the old one is only for a fastgate 0.8, so nothing is left to do.
    let has_main = old_alone(&home).is_some();
    let old = has_main || old_beside_new(&home).is_some();
    let files = old.then(|| OLD_MAIN.into()).into_iter().collect();
    Ok((home, OldFiles { files, has_main }))
}

fn global_dir(m: &ArgMatches) -> Result<PathBuf, Failure> {
    if let Some(dir) = m.try_get_one::<String>(CONFIG_DIR.key).ok().flatten() {
        return Ok(PathBuf::from(dir));
    }
    if let Ok(dir) = std::env::var(CONFIG_DIR.env)
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    Ok(fastgate_store::locate()?.path)
}

fn checked(root: &Path, old: &OldFiles, global: bool) -> Outcome {
    let moved = Moved {
        root: root.to_owned(),
        old: old.files.clone(),
        ..Moved::default()
    };
    let out = outcome(&moved, Step::Show);
    if old.files.is_empty() {
        return out.text("no old config file is there\n");
    }
    if global && !old.has_main {
        return out.text(text::nothing(&moved, global));
    }
    let is_moved = !global && root.join(PROJECT).is_file();
    let next = match (old.has_main, global) {
        (true, true) => "fastgate config migrate --global",
        (true, false) if is_moved => "fastgate config migrate --remove-old",
        (true, false) => "fastgate config migrate",
        (false, _) => "fastgate help config-files",
    };
    let does = if next.ends_with("--remove-old") {
        "deletes them"
    } else {
        "says what to do"
    };
    let why = format!(
        "{} old config file(s) are still there; `{next}` {does}",
        old.files.len()
    );
    let fault = Diagnostic::error(&codes::config::OLD_FILES, why).next(next);
    out.text(text::list("old files:", &moved.old))
        .diagnostics(vec![fault])
        .exit(Exit::Failed)
}

/// The lists of `--json`.
fn outcome(moved: &Moved, step: Step) -> Outcome {
    let files = moved
        .files
        .iter()
        .map(|file| json!({"path": file.path, "state": file.state.word(), "text": file.shown()}));
    let checks = moved.checks.iter().map(check);
    Outcome::new()
        .field("root", &moved.root)
        .field("step", step.word())
        .field("written", moved.written)
        .field("files", files.collect::<Vec<_>>())
        .field("old_files", &moved.old)
        .field("removed", &moved.removed)
        .field("not_carried", &moved.notes)
        .field("checks", checks.collect::<Vec<_>>())
}

fn check(check: &Compared) -> Value {
    let changes = check
        .changes
        .iter()
        .map(|change| json!({"what": change.what, "old": change.old, "new": change.new}));
    json!({
        "old": check.old,
        "new": check.new,
        "outcome": check.outcome.word(),
        "changes": changes.collect::<Vec<_>>(),
    })
}
