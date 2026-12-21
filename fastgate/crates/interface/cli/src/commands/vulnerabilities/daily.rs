//! The refresh by itself: a process of its own that a run, a gate or another check starts once its
//! answer is out. Nobody waits for it, and nobody stops it.

use super::{check, fault};
use crate::frame::spec::{Failure, Outcome};
use crate::version::EMBEDDED;
use fastgate_base::env::LEASE_ENV;
use fastgate_store::Home;
use fastgate_vulnerabilities::{Every, Source, Table, When};
use std::process::{Command, Stdio};

/// The hidden flag of that process.
pub(super) const FLAG: &str = "if-due";

/// Starts it when a list that a project here uses is due. Never in CI, where the machine is gone
/// before the next run, and never inside another run, whose clean-up would wait for it or end it.
pub(crate) fn start_refresh(home: &Home) {
    let ci = std::env::var("CI").ok();
    if !may_start(ci.as_deref(), std::env::var_os(LEASE_ENV).is_some()) || !due(home) {
        return;
    }
    // A refresh that cannot start is tried again after the next answer.
    let _ = start();
}

/// `ci` is the variable itself, because an agent in CI counts as an agent.
fn may_start(ci: Option<&str>, inside_a_run: bool) -> bool {
    matches!(ci, None | Some("" | "0" | "false")) && !inside_a_run
}

/// Whether the network may be asked now, and has something to say. The cheap answers come first.
fn due(home: &Home) -> bool {
    if Table::size(home) == 0 || Source::of_this_process(EMBEDDED).is_err() {
        return false;
    }
    let Ok(machine) = check::machine(home) else {
        return false;
    };
    let every = Every(machine.refresh_days);
    let malware = machine.npm_malware;
    let Ok(table) = Table::open(home) else {
        return false;
    };
    let is_due = |language| {
        let state = table.state(language).ok().flatten();
        fastgate_vulnerabilities::due(every, language, state.as_ref(), malware)
    };
    machine.enabled && (table.languages().unwrap_or_default().into_iter()).any(is_due)
}

fn start() -> std::io::Result<()> {
    let mut command = Command::new(fastgate_base::own_program::startable()?);
    command
        .args(["vulnerabilities", "refresh", "--if-due"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED: u32 = 0x0000_0008;
        const OWN_GROUP: u32 = 0x0000_0200;
        const BELOW_NORMAL: u32 = 0x0000_4000;
        command.creation_flags(DETACHED | OWN_GROUP | BELOW_NORMAL);
    }
    // Its folder would else keep a removed worktree busy.
    if let Ok(home) = fastgate_store::locate() {
        command.current_dir(home.path);
    }
    fastgate_base::launch::spawn(&mut command).map(drop)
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
    fn neither_ci_nor_a_run_starts_a_refresh() {
        assert!(may_start(None, false) && may_start(Some("false"), false));
        assert!(!may_start(Some("true"), false) && !may_start(None, true));
    }

    #[test]
    fn nothing_is_due_on_a_machine_no_project_used_a_list_on() {
        let folder = tempfile::tempdir().expect("a folder");
        assert!(!due(&Home::fixture(folder.path())));
    }
}
