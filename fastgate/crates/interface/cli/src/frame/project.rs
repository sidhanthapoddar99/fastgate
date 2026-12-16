//! Public commands must find the project's fastgate.toml before accessing the home or queue.
//! A named config can override this file but cannot stand in for an absent project.

use super::spec::Failure;
use crate::selection::missing;
use clap::ArgMatches;
use fastgate_base::env::CONFIG_ENV;
use fastgate_diag::{Diagnostic, codes::config::PROJECT_REQUIRED};
use fastgate_workspace::config::{Find, PROJECT_FILE, find};
use std::path::PathBuf;

pub(crate) fn require(command: &str, args: &ArgMatches) -> Result<(), Failure> {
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
            if matches!(command, "run" | "plan" | "check")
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
