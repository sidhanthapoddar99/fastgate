//! The look for a newer release beside a person's run: at most once a day, never waited for, and
//! one line after the run. An agent, a script, CI and a document reader never start it or see it.

use crate::version::{EMBEDDED, shown};
use fastgate_base::starter::Starter;
use fastgate_base::version::newer;
use fastgate_update::{Checked, Look, Manager, Source};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// What a person's run carries to its end.
#[derive(Debug)]
pub(crate) struct Daily {
    home: PathBuf,
    /// The newest release the last look found.
    newest: Option<String>,
    /// The look that runs now, when one was due.
    look: Option<Look>,
}

/// Starts the day's look when one is due, or carries the newer release already known. `draws`:
/// the run shows the live view, which no document reader and no agent gets.
pub(crate) fn start(draws: bool, home: &Path) -> Option<Daily> {
    let terminal = draws && std::io::stdout().is_terminal() && std::io::stderr().is_terminal();
    if !terminal || !for_a_person(Starter::of_this_process()) {
        return None;
    }
    let source = Source::of_this_process(EMBEDDED)?;
    let last = Checked::read(home);
    let due = Checked::due(last.as_ref(), fastgate_base::time::now_ms());
    let newest = last.and_then(|checked| checked.newest);
    let setting = || fastgate_workspace::config::check_updates(home);
    let looks = wanted(due, newest.as_deref(), shown(), setting)?;
    // A look that cannot start is tried again by the next run.
    let look = looks.then(|| Look::start(&source).ok()).flatten();
    Some(Daily {
        home: home.to_path_buf(),
        newest,
        look,
    })
}

fn for_a_person(starter: &Starter) -> bool {
    matches!(starter, Starter::Person)
}

/// Whether the run carries anything to its end, and then whether it looks. The setting is read
/// only when there is something to do.
fn wanted(
    due: bool,
    newest: Option<&str>,
    have: &str,
    setting: impl FnOnce() -> bool,
) -> Option<bool> {
    let known = newest.is_some_and(|version| newer(version, have));
    ((due || known) && setting()).then_some(due)
}

impl Daily {
    /// The line about a newer release, or nothing. A look that has not ended is stopped, and the
    /// next run starts it again; one that found nothing keeps the release known before.
    pub(crate) fn finish(self, exit: u8) -> String {
        let found = self.look.and_then(Look::finish);
        let newest = match found {
            None => self.newest,
            Some(found) => {
                let newest = found.or(self.newest);
                super::keep(&self.home, newest.clone());
                newest
            }
        };
        line(exit, newest.as_deref(), shown())
    }
}

/// A run that could not finish, or was stopped, has its own words to read.
fn line(exit: u8, newest: Option<&str>, have: &str) -> String {
    line_for(exit, newest, have, || {
        fastgate_base::own_program::own()
            .ok()
            .and_then(|own| Manager::of(&own.path))
    })
}

fn line_for(
    exit: u8,
    newest: Option<&str>,
    have: &str,
    manager: impl FnOnce() -> Option<Manager>,
) -> String {
    match newest {
        Some(version) if exit <= 1 && newer(version, have) => {
            format!("{}\n", super::is_out_for(version, have, manager()))
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_person_gets_the_look_and_the_line() {
        let agent = Starter::Agent {
            name: "Codex".into(),
            session: None,
        };
        assert!(for_a_person(&Starter::Person));
        for other in [agent, Starter::Ci, Starter::Script, Starter::Unknown] {
            assert!(!for_a_person(&other), "{other:?}");
        }
    }

    #[test]
    fn a_run_without_the_live_view_starts_nothing() {
        assert!(start(false, Path::new("/nowhere")).is_none());
    }

    #[test]
    fn it_looks_when_a_day_has_passed_and_only_tells_before_that() {
        let on = || true;
        assert_eq!(wanted(true, None, "0.3.1", on), Some(true));
        assert_eq!(wanted(true, Some("0.3.2"), "0.3.1", on), Some(true));
        assert_eq!(wanted(false, Some("0.3.2"), "0.3.1", on), Some(false));
    }

    #[test]
    fn the_setting_turns_it_off_and_is_not_read_when_there_is_nothing_to_do() {
        assert_eq!(wanted(true, Some("0.3.2"), "0.3.1", || false), None);
        let unread = || panic!("nothing is due and nothing newer is known");
        assert_eq!(wanted(false, Some("0.3.1"), "0.3.1", unread), None);
        let unread = || panic!("nothing is due and nothing newer is known");
        assert_eq!(wanted(false, None, "0.3.1", unread), None);
    }

    #[test]
    fn the_line_names_both_versions_and_only_a_judged_run_has_it() {
        let said = "fastgate 0.3.2 is out; you have 0.3.1. Run `fastgate update`.\n";
        assert_eq!(line_for(0, Some("0.3.2"), "0.3.1", || None), said);
        assert_eq!(line_for(1, Some("0.3.2"), "0.3.1", || None), said);
        let mise = "fastgate 0.3.2 is out; you have 0.3.1. Run `mise upgrade`.\n";
        assert_eq!(
            line_for(0, Some("0.3.2"), "0.3.1", || Some(Manager::Mise)),
            mise
        );
        for exit in [2, 3, 130] {
            assert_eq!(line(exit, Some("0.3.2"), "0.3.1"), "", "exit {exit}");
        }
        assert_eq!(line(0, Some("0.3.1"), "0.3.1"), "");
        assert_eq!(line(0, None, "0.3.1"), "");
    }
}
