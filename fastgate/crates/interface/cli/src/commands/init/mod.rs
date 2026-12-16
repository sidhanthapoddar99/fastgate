//! Write a project's first config from its manifests, with the project's `.fastgate/` folder
//! beside it, and check it.

#[cfg(test)]
mod tests;

use super::check;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, PROJECT_FOLDER};
use fastgate_workspace::git::Repo;
use fastgate_workspace::init::project_folder::{self, NewFile};
use fastgate_workspace::init::{self, Found};
use serde_json::{Value, json};
use std::io;
use std::path::Path;

pub(crate) const SPEC: Spec = Spec {
    name: "init",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "init",
        examples: &[
            Example {
                run: "fastgate init",
                does: "Write fastgate.toml and the .fastgate/ folder in the current folder, the project's root, and check them",
            },
            Example {
                run: "fastgate init --print",
                does: "Print the config, name the other files, and write nothing",
            },
        ],
        failing: &[Example {
            run: "fastgate init",
            does: "Exit 2: fastgate.toml and the .fastgate/ folder already exist",
        }],
        related: &["check", "plan", "run"],
        exit_codes: &[
            (0, "something new was written, or the config was printed"),
            (
                2,
                "everything exists already, the folder is in no git work tree, or no manifest proves a test",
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
             manifests do not prove is left out and named. It also makes the project's .fastgate/ \
             folder: targets/ for target files that Git keeps, and a .gitignore for local/, which \
             holds one person's own. An existing file is never replaced, so in a project that has \
             a fastgate.toml it adds what the folder lacks and nothing else. To change an answer, \
             edit the file.",
        )
        .arg(
            Arg::new("print")
                .long("print")
                .action(ArgAction::SetTrue)
                .help("Print the config to the terminal, name the other files, and write nothing"),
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
    let kept = present(&path)?;
    let folder = missing_folder(&root)?;
    if kept && !print {
        return add_folder(&root, &path, &folder);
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
        let text = format!("{text}{}", also(kept, &folder));
        return Ok(with_folder(outcome, kept, &folder)
            .text(text)
            .field("path", Value::Null));
    }
    let Some(shown) = path.to_str() else {
        let why = "the project path cannot be written as UTF-8";
        let refused = Diagnostic::error(&codes::config::UNREADABLE, why);
        return Err(refused.at(Location::file(&path)).into());
    };
    // The config comes last, so of two runs at the same time only the one that writes it passes.
    let mut unflushed = project_folder::make(&root, &folder)?;
    unflushed.extend(project_folder::unflushed(publish(&path, &text)?, &path));
    // The files count as listed from here on, as they will once they are added.
    files.push(PROJECT_FILE.to_owned());
    files.extend(folder.iter().map(|file| file.path.to_owned()));
    files.sort_unstable();
    files.dedup();
    let loaded =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(path.clone())))
            .map_err(Failure)?;
    let tree = selection::tree_with_tracked(&loaded, &loaded.compiled, &files);
    let (diagnostics, hints) = check::findings(&loaded, unflushed, tree, &files);
    let add = match folder.is_empty() {
        true => format!("git add {PROJECT_FILE}"),
        false => format!("git add {PROJECT_FILE} {PROJECT_FOLDER}"),
    };
    Ok(with_folder(outcome, kept, &folder)
        .text(summary(&found, (shown, &folder), &diagnostics, &hints))
        .field("path", shown)
        .field("hints", hints)
        .diagnostics(diagnostics)
        .next(add)
        .next("fastgate run"))
}

/// The files that the project's folder lacks, which none does where it is fastgate's own home.
fn missing_folder(root: &Path) -> Result<Vec<NewFile>, Failure> {
    let home = fastgate_store::locate().ok().map(|home| home.path);
    let user_home = std::env::home_dir();
    Ok(project_folder::missing(
        root,
        home.as_deref(),
        user_home.as_deref(),
    )?)
}

/// Gives a project that has its config what its folder lacks, and leaves the config alone.
fn add_folder(root: &Path, config: &Path, folder: &[NewFile]) -> Result<Outcome, Failure> {
    if folder.is_empty() {
        return Err(exists(config));
    }
    let unflushed = project_folder::make(root, folder)?;
    let mut text = format!("{PROJECT_FILE} is there already and stays as it was\n");
    for file in folder {
        text.push_str(&format!("Wrote {}\n", file.path));
    }
    Ok(with_folder(Outcome::new(), true, folder)
        .text(text)
        .field("path", Value::Null)
        .diagnostics(unflushed)
        .next(format!("git add {PROJECT_FOLDER}"))
        .next("fastgate check"))
}

fn with_folder(outcome: Outcome, kept: bool, folder: &[NewFile]) -> Outcome {
    let paths: Vec<_> = folder.iter().map(|file| file.path).collect();
    outcome.field("kept", kept).field("folder", paths)
}

/// What `--print` says of the files it does not print: a comment, so its output stays a config.
fn also(kept: bool, folder: &[NewFile]) -> String {
    let paths: Vec<_> = folder.iter().map(|file| file.path).collect();
    let (paths, none) = (paths.join(" and "), paths.is_empty());
    match (kept, none) {
        (false, true) => String::new(),
        (false, false) => format!("\n# `fastgate init` makes {paths} too.\n"),
        (true, true) => format!("\n# {PROJECT_FILE} exists, so `fastgate init` writes nothing.\n"),
        (true, false) => format!(
            "\n# {PROJECT_FILE} exists and stays as it is. `fastgate init` makes {paths}.\n"
        ),
    }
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
Review and commit the boundary paths. With `--changed`, edits select the boundaries that
own those files and any boundaries that use them. Add extra inputs to the target's `reads`.
This config defines tests only. Add lint and typecheck units to run them in `fastgate gate`.";

fn summary(
    found: &Found,
    (path, folder): (&str, &[NewFile]),
    diagnostics: &[Diagnostic],
    hints: &[String],
) -> String {
    let mut lines = vec![format!("Wrote {path}")];
    for target in &found.targets {
        lines.push(format!("  {} from {}", target.name, target.source));
    }
    lines.extend(folder.iter().map(|file| format!("Wrote {}", file.path)));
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

fn present(path: &Path) -> Result<bool, Failure> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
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
