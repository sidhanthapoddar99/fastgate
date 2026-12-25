//! Project commands must find the project's own file before they access the home or the queue. A
//! config that a flag names is that file, or in the older form lies beside it, so it can't stand in
//! for a project that is not there.

use super::spec::{Failure, Project, Spec};
use crate::selection::missing;
use clap::ArgMatches;
use fastgate_base::config_files::{OLD_MAIN, PROJECT};
use fastgate_base::env::CONFIG_ENV;
use fastgate_diag::{Diagnostic, codes::config::PROJECT_REQUIRED};
use fastgate_workspace::config::{Find, PROJECT_FOLDER, find};
use std::path::{Path, PathBuf};

pub(super) fn require(spec: &Spec, sub: &ArgMatches) -> Result<(), Failure> {
    match spec.project {
        Project::Anywhere => return Ok(()),
        Project::When(needs_project) if !needs_project(sub) => return Ok(()),
        Project::After(enter) => enter(sub)?,
        Project::Required | Project::When(_) => {}
    }
    let file = if let Some(path) = named(super::leaf(sub)) {
        beside(&std::path::absolute(path).map_err(missing)?)
    } else {
        let start = std::env::current_dir().map_err(missing)?;
        let (_, file) = find(&Find::Upward(start.clone())).map_err(|d| {
            let mut fault = missing(d.cause).note(missing::ELSEWHERE);
            if matches!(spec.name, "run" | "plan" | "check")
                && d.code.id == fastgate_diag::codes::config::NOT_FOUND.id
                && let Some(notes) = missing::notes(&start)
            {
                fault.notes.extend(notes);
            }
            fault
        })?;
        file
    };
    if !file.is_file() {
        return Err(missing(format!("{} is not a file", file.display())).into());
    }
    Ok(())
}

/// The config file that a flag or the environment names.
fn named(args: &ArgMatches) -> Option<PathBuf> {
    let flag = args.try_get_one::<PathBuf>("config").ok().flatten();
    flag.cloned()
        .or_else(|| std::env::var_os(CONFIG_ENV).map(PathBuf::from))
}

/// Whether `args`, the environment or this folder name a project with its config in `.fastgate/`.
/// A folder without a project is none.
pub(crate) fn is_in_new_form(args: &ArgMatches) -> bool {
    let file = match named(args) {
        Some(path) => std::path::absolute(path).ok().map(|path| beside(&path)),
        None => {
            let start = std::env::current_dir().ok();
            let found = start.and_then(|start| find(&Find::Upward(start)).ok());
            found.map(|(_, file)| file)
        }
    };
    file.is_some_and(|file| file.ends_with(PROJECT) && file.is_file())
}

/// The main file of the project that the file `named` belongs to.
fn beside(named: &Path) -> PathBuf {
    let folder = named.parent().unwrap_or(named);
    match folder.ends_with(PROJECT_FOLDER) {
        true => folder.with_file_name(PROJECT),
        false => folder.join(OLD_MAIN),
    }
}

fn missing(why: impl std::fmt::Display) -> Diagnostic {
    let cause = format!("{why}. Run `fastgate init` in the project root to create {PROJECT}.");
    Diagnostic::error(&PROJECT_REQUIRED, cause).next("fastgate init")
}

#[cfg(test)]
mod tests {
    use super::{Project, beside};
    use crate::commands;
    use std::path::Path;

    #[test]
    fn a_named_config_belongs_to_the_project_that_it_lies_in() {
        let main = |named| beside(Path::new(named));
        let of_today = Path::new("/shop/.fastgate/fastgate.yaml");
        assert_eq!(main("/shop/.fastgate/fastgate.yaml"), of_today);
        assert_eq!(main("/shop/.fastgate/another.yaml"), of_today);
        assert_eq!(main("/shop/another.toml"), Path::new("/shop/fastgate.toml"));
    }

    #[test]
    fn only_commands_that_act_on_a_project_require_its_file() {
        let mut required = Vec::new();
        let mut conditional = Vec::new();
        let mut anywhere = Vec::new();
        for spec in commands::ALL {
            match spec.project {
                Project::Required | Project::After(_) => required.push(spec.name),
                Project::When(_) => conditional.push(spec.name),
                Project::Anywhere => anywhere.push(spec.name),
            }
        }
        required.sort_unstable();
        conditional.sort_unstable();
        anywhere.sort_unstable();
        assert_eq!(
            required,
            [
                "check",
                "drift",
                "gate",
                "improve",
                "last",
                "lint",
                "merge",
                "plan",
                "run",
                "times",
                "typecheck",
                "why"
            ]
        );
        assert_eq!(conditional, ["config", "status", "vulnerabilities"]);
        assert_eq!(
            anywhere,
            [
                "analyze",
                "cache",
                "db",
                "doctor",
                "explain",
                "export",
                "help",
                "home",
                "init",
                "projects",
                "queue",
                "report",
                "resources",
                "schema",
                "setup",
                "tui",
                "uninstall",
                "update",
                "wrap-db"
            ]
        );
    }
}
