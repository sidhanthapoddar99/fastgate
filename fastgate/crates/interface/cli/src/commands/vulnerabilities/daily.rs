//! The refresh by itself: a process of its own that a run, a gate or another check starts once its
//! answer is out. Nobody waits for it, and nobody stops it.

use super::{check, fault};
use crate::frame::spec::{Failure, Outcome};
use crate::version::EMBEDDED;
use fastgate_base::env::LEASE_ENV;
use fastgate_store::{Home, Located};
use fastgate_vulnerabilities::{Every, Source, Table, When};
use std::path::Path;
use std::process::Command;

/// The hidden flag of that process.
pub(super) const FLAG: &str = "if-due";

/// The same process, when a person in the live view asked for it: it reads every list.
pub(super) const ASKED: &str = "beside";

/// Starts it when a list that a project here uses is due. Never in CI, where the machine is gone
/// before the next run, and never inside another run, whose clean-up would wait for it or end it.
pub(crate) fn start_refresh(home: &Home) {
    let inside_a_run = std::env::var_os(LEASE_ENV).is_some();
    if inside_a_run || fastgate_base::starter::in_ci() || !due(home) {
        return;
    }
    // A refresh that cannot start is tried again after the next answer.
    let _ = start(home.root(), FLAG);
}

/// Starts one that reads every list now, whatever its age, and does not wait for it.
pub(crate) fn read_lists(home: &Located) -> Result<(), String> {
    Source::of_this_process(EMBEDDED)?;
    let none =
        || "no project here was checked yet, so no list is needed: a run checks one".to_owned();
    let home = Home::existing(home).map_err(|fault| fault.cause)?;
    let home = home.filter(|home| Table::size(home) > 0).ok_or_else(none)?;
    let machine = check::machine(&home).map_err(|failure| {
        let first = failure.0.into_iter().next().map(|fault| fault.cause);
        first.unwrap_or_else(|| "fastgate's global config could not be read".to_owned())
    })?;
    if !machine.enabled {
        return Err("this machine checks no project, because enabled = false".into());
    }
    let table = Table::open(&home).map_err(|e| e.to_string())?;
    if table.languages().unwrap_or_default().is_empty() {
        return Err(none());
    }
    start(home.root(), ASKED).map_err(|e| format!("the refresh could not start: {e}"))
}

/// Whether the network may be asked now, and has something to say. The cheap answers come first.
fn due(home: &Home) -> bool {
    if Table::size(home) == 0 || Source::of_this_process(EMBEDDED).is_err() {
        return false;
    }
    let Ok(machine) = check::machine(home) else {
        return false;
    };
    if !machine.enabled || machine.refresh_days == 0 {
        return false;
    }
    let every = Every(machine.refresh_days);
    let malware = machine.npm_malware;
    let Ok(table) = Table::open(home) else {
        return false;
    };
    let is_due = |language| {
        let state = table.state(language).ok().flatten();
        fastgate_vulnerabilities::due(every, language, state.as_ref(), malware)
    };
    (table.languages().unwrap_or_default().into_iter()).any(is_due)
}

fn start(home: &Path, flag: &str) -> std::io::Result<()> {
    let mut command = Command::new(fastgate_base::own_program::startable()?);
    command.args(["vulnerabilities", "refresh"]);
    command.arg(format!("--{flag}"));
    // Its folder would else keep a removed worktree busy.
    command.current_dir(home);
    fastgate_base::launch::detached(&mut command)
}

/// What that process does. Its answer goes nowhere: the table keeps why a list was not read.
pub(super) fn refresh(asked: bool) -> Result<Outcome, Failure> {
    fastgate_vulnerabilities::confine();
    let home = Home::open(&fastgate_store::locate()?)?;
    let machine = check::machine(&home)?;
    if machine.enabled {
        let source = Source::of_this_process(EMBEDDED).map_err(fault)?;
        let when = match asked {
            true => When::Now,
            false => When::Due(Every(machine.refresh_days)),
        };
        fastgate_vulnerabilities::refresh(&home, &source, &[], machine.npm_malware, when)
            .map_err(fault)?;
    }
    Ok(Outcome::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_due_on_a_machine_no_project_used_a_list_on() {
        let folder = tempfile::tempdir().expect("a folder");
        assert!(!due(&Home::fixture(folder.path())));
    }
}
