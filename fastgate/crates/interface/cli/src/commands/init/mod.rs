//! Write a project's first config from its manifests, with the project's `.fastgate/` folder
//! beside it, and check it.

#[cfg(test)]
mod tests;

use super::check;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::config_files::PROJECT as CONFIG;
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_workspace::config::form::SINCE;
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FOLDER, folder_is_home};
use fastgate_workspace::git::Repo;
use fastgate_workspace::init::project_folder::{self, NewFile};
use fastgate_workspace::init::{self, Found};
use fastgate_workspace::select::reach::default_targets;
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
                does: "Write .fastgate/fastgate.yaml and one .fastgate/boundaries/<name>.yaml per part of the code in the current folder, the project's root, and check them",
            },
            Example {
                run: "fastgate init --print",
                does: "Print every file it would write, and write nothing",
            },
        ],
        failing: &[Example {
            run: "fastgate init",
            does: "Exit 2: .fastgate/fastgate.yaml already exists, or a config of an older form does",
        }],
        related: &["check", "plan", "run"],
        exit_codes: &[
            (0, "something new was written, or the config was printed"),
            (
                2,
                "everything exists already, the project has a config of an older form, the folder is in no git work tree, or no manifest proves a check",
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
            "Write the smallest config that checks the project. Run it at the project's root. It \
             reads the files git lists and their manifests, for Rust, Go, Python, TypeScript, \
             JavaScript, C, C++ and C#, and starts none of their tools. What the manifests do not \
             prove is left out and named. .fastgate/fastgate.yaml holds the settings of the whole \
             project. Each part of the code gets a file of its own, \
             .fastgate/boundaries/<name>.yaml, with its paths and its language. Its tests, lint, \
             format and type check follow from these two, so a file says only what differs. A \
             .gitignore in .fastgate/ leaves out local/, which holds one person's own. An existing \
             file is never replaced, so in a project that has a config it adds that .gitignore \
             when it is missing and nothing else. It writes nothing beside a config of fastgate 0.8, \
             which fastgate 0.9.0 can still convert. To change an answer, edit the file.",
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
    let path = root.join(CONFIG);
    let print = matches.get_flag("print");
    let kept = present(&path)?;
    let folder = project_folder::missing(&root)?;
    if kept && !print {
        return add_folder(&root, &path, &folder);
    }
    if !kept && let Some(old) = project_folder::older_config(&root)? {
        return Err(older(&old));
    }
    room(&root)?;
    let mut files = Repo::open(&root)?.files()?;
    let found = init::scan(&root, &files);
    let outcome = described(&found);
    if found.parts.is_empty() {
        let why = "no manifest here proves a check, so there is no boundary to write";
        let mut nothing = Diagnostic::error(&codes::config::BAD_VALUE, why)
            .at(Location::file(&root))
            .next("fastgate help config-files");
        nothing.notes = found.left_out.iter().map(init::LeftOut::line).collect();
        return Ok(outcome.field("path", Value::Null).diagnostic(nothing));
    }
    let text = &found.project;
    let mut folder = folder;
    folder.extend(found.boundaries.iter().cloned());
    if print {
        return Ok(with_folder(outcome, kept, &folder)
            .text(printed(kept, text, &folder))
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
    unflushed.extend(project_folder::unflushed(publish(&path, text)?, &path));
    // The files count as listed from here on, as they will once they are added.
    files.push(CONFIG.to_owned());
    files.extend(folder.iter().map(|file| file.path.clone()));
    files.sort_unstable();
    files.dedup();
    let loaded =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(path.clone())))
            .map_err(Failure)?;
    let tree = selection::tree_with_tracked(&loaded, &loaded.compiled, &files);
    let (diagnostics, mut hints) = check::findings(&loaded, unflushed, tree, &files);
    let tests = default_targets(loaded.compiled.model()).next().is_some();
    hints.extend((!tests).then(|| NO_TESTS.to_owned()));
    let mut out = with_folder(outcome, kept, &folder)
        .text(summary(&found, (shown, &folder), &diagnostics, &hints))
        .field("path", shown)
        .field("hints", hints)
        .diagnostics(diagnostics)
        .next(format!("git add {PROJECT_FOLDER}"));
    for cmd in missing_cargo_locks(&root, &found) {
        out = out.next(cmd);
    }
    Ok(out.next(if tests {
        "fastgate run"
    } else {
        "fastgate gate --all"
    }))
}

/// Returns `cargo generate-lockfile` commands for Rust workspaces discovered by `init` that lack a
/// `Cargo.lock` in their folder or any ancestor up to `root`.
fn missing_cargo_locks(root: &Path, found: &init::Found) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut cmds = Vec::new();
    for part in &found.parts {
        if part.language != fastgate_workspace::config::CodeLanguage::Rust {
            continue;
        }
        let dir = part.at();
        if has_cargo_lock(root, dir) || !seen.insert(part.source.as_str()) {
            continue;
        }
        if dir.is_empty() {
            cmds.push("cargo generate-lockfile".to_owned());
        } else {
            cmds.push(format!(
                "cargo generate-lockfile --manifest-path {}",
                part.source
            ));
        }
    }
    cmds
}

fn has_cargo_lock(root: &Path, rel_dir: &str) -> bool {
    let mut cur = if rel_dir.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel_dir)
    };
    loop {
        if cur.join("Cargo.lock").is_file() {
            return true;
        }
        if cur == root || !cur.pop() {
            return false;
        }
    }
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
    let mut text = format!("{CONFIG} is there already and stays as it was\n");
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
            "# {CONFIG} exists and stays as it is, so `fastgate init` writes no boundary.\n"
        ),
        false => String::new(),
    };
    let config = (CONFIG, config);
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
    let part = |part: &init::Part| json!({ "name": part.name, "source": part.source, "language": part.language.word() });
    let parts: Vec<_> = found.parts.iter().map(part).collect();
    let boundary = |file: &NewFile| json!({ "path": file.path, "text": file.text });
    let files: Vec<_> = found.boundaries.iter().map(boundary).collect();
    Outcome::new()
        .field("found", parts)
        .field("left_out", left_out)
        .field("config", found.project.as_str())
        .field("boundaries", files)
}

/// `fastgate run` alone runs tests, and a gate that ran none is not green.
const NO_TESTS: &str = "no check here runs tests yet, so `fastgate run` has nothing to do; \
                        `fastgate gate --all` runs the others, and is green once one runs tests";

/// What a person must know about the files, and cannot see in them.
const ADVICE: &str = "\
Read the paths and commit the files. With `--changed`, an edit selects the boundary that has the
file and each boundary that uses it. A file that the tests read outside of their paths goes into
`test`, `reads`. A lint, format or type check comes by itself once the project has a tool for it.";

fn summary(
    found: &Found,
    (path, folder): (&str, &[NewFile]),
    diagnostics: &[Diagnostic],
    hints: &[String],
) -> String {
    let mut lines = vec![format!("Wrote {path}")];
    for part in &found.parts {
        lines.push(format!("  {} from {}", part.name, part.source));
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

/// A second config beside an older one would leave out what the older one says.
fn older(path: &Path) -> Failure {
    let why = format!(
        "this project has a config of fastgate 0.8, {}, so init writes nothing. Delete it, or let \
         fastgate {SINCE} convert it, the last version that can: `fastgate config migrate`",
        path.display()
    );
    Diagnostic::error(&codes::config::OLD_LAYOUT, why)
        .at(Location::file(path))
        .next("fastgate help config-files")
        .into()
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
