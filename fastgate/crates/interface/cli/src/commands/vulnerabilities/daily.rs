//! The refresh by itself: a process of its own that a run, a gate or another check starts once its
//! answer is out. Nobody waits for it, and nobody stops it.

use super::{check, fault};
use crate::frame::spec::{Failure, Outcome};
use crate::version::EMBEDDED;
use fastgate_base::env::LEASE_ENV;
use fastgate_store::Home;
use fastgate_vulnerabilities::{Every, Source, Table, When};
use std::process::Command;

/// The hidden flag of that process.
pub(super) const FLAG: &str = "if-due";

/// Starts it when a list that a project here uses is due. Never in CI, where the machine is gone
/// before the next run, and never inside another run, whose clean-up would wait for it or end it.
pub(crate) fn start_refresh(home: &Home) {
    let inside_a_run = std::env::var_os(LEASE_ENV).is_some();
    if inside_a_run || fastgate_base::starter::in_ci() || !due(home) {
        return;
    }
    // A refresh that cannot start is tried again after the next answer.
    let _ = start(home);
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

fn start(home: &Home) -> std::io::Result<()> {
    let mut command = Command::new(fastgate_base::own_program::startable()?);
    command.args(["vulnerabilities", "refresh", "--if-due"]);
    // Its folder would else keep a removed worktree busy.
    command.current_dir(home.root());
    fastgate_base::launch::detached(&mut command)
}

/// What that process does. Its answer goes nowhere: the table keeps why a list was not read.
pub(super) fn refresh() -> Result<Outcome, Failure> {
    fastgate_vulnerabilities::confine();
    let home = Home::open(&fastgate_store::locate()?)?;
    let machine = check::machine(&home)?;
    if machine.enabled {
        let source = Source::of_this_process(EMBEDDED).map_err(fault)?;
        let when = When::Due(Every(machine.refresh_days));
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
