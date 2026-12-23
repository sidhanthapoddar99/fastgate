//! Project commands must find the project's fastgate.toml before accessing the home or queue.
//! A named config can override this file but cannot stand in for an absent project.

use super::spec::{Failure, Project, Spec};
use crate::selection::missing;
use clap::ArgMatches;
use fastgate_base::env::CONFIG_ENV;
use fastgate_diag::{Diagnostic, codes::config::PROJECT_REQUIRED};
use fastgate_workspace::config::{Find, PROJECT_FILE, find};
use std::path::PathBuf;

pub(super) fn require(spec: &Spec, sub: &ArgMatches) -> Result<(), Failure> {
    match spec.project {
        Project::Anywhere => return Ok(()),
        Project::When(needs_project) if !needs_project(sub) => return Ok(()),
        Project::After(enter) => enter(sub)?,
        Project::Required | Project::When(_) => {}
    }
    let args = super::leaf(sub);
    let named = args
        .try_get_one::<PathBuf>("config")
        .ok()
        .flatten()
        .cloned()
        .or_else(|| std::env::var_os(CONFIG_ENV).map(PathBuf::from));
    let file = if let Some(path) = named {
        path.with_file_name(PROJECT_FILE)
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

fn missing(why: impl std::fmt::Display) -> Diagnostic {
    let cause = format!("{why}. Run `fastgate init` in the project root to create {PROJECT_FILE}.");
    Diagnostic::error(&PROJECT_REQUIRED, cause).next("fastgate init")
}

#[cfg(test)]
mod tests {
    use super::Project;
    use crate::commands;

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
