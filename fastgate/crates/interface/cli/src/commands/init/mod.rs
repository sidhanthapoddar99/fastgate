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
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, PROJECT_FOLDER, folder_is_home};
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
                does: "Write fastgate.toml and one .fastgate/boundaries/<name>.toml per boundary in the current folder, the project's root, and check them",
            },
            Example {
                run: "fastgate init --print",
                does: "Print every file it would write, and write nothing",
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
        .about("Write the project's first config from its manifests")
        .long_about(
            "Write the smallest config that runs the project's tests. Run it at the project's root. \
             It reads the files git lists and their manifests, for Rust, Go, pytest, Vitest, Jest, \
             Bun, CMake and .NET, and starts none of their tools. What the manifests do not prove \
             is left out and named. fastgate.toml holds the settings of the whole project. Each \
             boundary gets a file of its own with the targets that test it, \
             .fastgate/boundaries/<name>.toml. A .gitignore in .fastgate/ leaves out local/, which \
             holds one person's own. An existing file is never replaced, so in a project that has \
             a config it adds that .gitignore when it is missing and nothing else. To change an \
             answer, edit the file.",
        )
        .arg(
            Arg::new("print")
                .long("print")
                .action(ArgAction::SetTrue)
                .help("Print every file it would write, and write nothing"),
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
    let folder = project_folder::missing(&root)?;
    if kept && !print {
        return add_folder(&root, &path, &folder);
    }
    room(&root)?;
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
    let mut folder = folder;
    folder.extend(found.boundary_files());
    if print {
        return Ok(with_folder(outcome, kept, &folder)
            .text(printed(kept, &text, &folder))
            .field("path", Value::Null));
    }
    let Some(shown) = path.to_str() else {
        let why = "the project path cannot be written as UTF-8";
        let refused = Diagnostic::error(&codes::config::UNREADABLE, why);
        return Err(refused.at(Location::file(&path)).into());
    };
    if let Some(file) = project_folder::first_boundary(&root)? {
        return Err(exists(&root.join(file)));
    }
    // The config comes last, so of two runs at the same time only the one that writes it passes.
    let mut unflushed = project_folder::make(&root, &folder)?;
    unflushed.extend(project_folder::unflushed(publish(&path, &text)?, &path));
    // The files count as listed from here on, as they will once they are added.
    files.push(PROJECT_FILE.to_owned());
    files.extend(folder.iter().map(|file| file.path.clone()));
    files.sort_unstable();
    files.dedup();
    let loaded =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(path.clone())))
            .map_err(Failure)?;
    let tree = selection::tree_with_tracked(&loaded, &loaded.compiled, &files);
    let (diagnostics, hints) = check::findings(&loaded, unflushed, tree, &files);
    Ok(with_folder(outcome, kept, &folder)
        .text(summary(&found, (shown, &folder), &diagnostics, &hints))
        .field("path", shown)
        .field("hints", hints)
        .diagnostics(diagnostics)
        .next(format!("git add {PROJECT_FILE} {PROJECT_FOLDER}"))
        .next("fastgate run"))
}

/// Refuses a folder whose `.fastgate/` is fastgate's own home, where no boundary can have a file.
fn room(root: &Path) -> Result<(), Failure> {
    let home = fastgate_store::locate().ok().map(|home| home.path);
    let user_home = std::env::home_dir();
    if !folder_is_home(root, home.as_deref(), user_home.as_deref()) {
        return Ok(());
    }
    let why = format!(
        "the {PROJECT_FOLDER} folder here is fastgate's own home, so a project's boundaries have no place in it; \
         keep the project in a folder of its own"
    );
    let refused = Diagnostic::error(&codes::config::BAD_VALUE, why);
    Err(refused.at(Location::file(root)).into())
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
    let paths: Vec<_> = folder.iter().map(|file| &file.path).collect();
    outcome.field("kept", kept).field("folder", paths)
}

/// Every file that a run without `--print` would write, each below a comment that names it.
fn printed(kept: bool, config: &str, folder: &[NewFile]) -> String {
    let mut text = match kept {
        true => format!(
            "# {PROJECT_FILE} exists and stays as it is, so `fastgate init` writes no boundary.\n"
        ),
        false => String::new(),
    };
    let config = (PROJECT_FILE, config);
    let files = folder
        .iter()
        .map(|file| (file.path.as_str(), file.text.as_str()));
    for (path, held) in std::iter::once(config).chain(files) {
        let gap = if text.is_empty() { "" } else { "\n" };
        text.push_str(&format!("{gap}# ===== {path} =====\n{held}"));
    }
    text
}

/// What was found, as the document's fields.
fn described(found: &Found) -> Outcome {
    let left_out = |left: &init::LeftOut| json!({ "at": left.at, "why": left.why });
    let left_out: Vec<_> = found.left_out.iter().map(left_out).collect();
    let names: Vec<_> = found.targets.iter().map(|target| &target.name).collect();
    let files = found.boundary_files();
    let boundary = |file: &NewFile| json!({ "path": file.path, "text": file.text });
    let files: Vec<_> = files.iter().map(boundary).collect();
    Outcome::new()
        .field("targets", names)
        .field("left_out", left_out)
        .field("config", found.config())
        .field("boundaries", files)
}

/// What a person must know about the files, and cannot see in them.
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
