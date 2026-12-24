//! The thread that answers what the pages ask of many runs.

use super::super::*;
use super::world::Does;
use crate::analysis::Ask;

/// What the pages hear after they asked these questions while the thread was busy.
fn answered(does: &Does, projects: &[&str]) -> Vec<(Ask, String)> {
    let (asks, asked) = channel();
    let (mail, inbox) = channel();
    for project in projects {
        let project = Some((*project).to_owned());
        asks.send(Ask::Improve { project }).expect("sent");
    }
    drop(asks);
    analyse(does, &asked, &mail);
    drop(mail);
    let said = inbox.iter().map(|mail| match mail {
        Mail::Said(Msg::Analysed { ask, read }) => (ask, read.expect_err("no runs")),
        _ => panic!("an answer"),
    });
    said.collect()
}

#[test]
fn of_the_questions_that_wait_only_the_newest_is_answered() {
    let said = answered(&Does::default(), &["a", "b", "c"]);
    let project = Some("c".to_owned());
    let why = "the world keeps no runs".to_owned();
    assert_eq!(said, [(Ask::Improve { project }, why)]);
}

#[test]
fn a_read_of_the_runs_that_panics_says_that_nothing_was_read() {
    let does = Does {
        analysis_panics: true,
        ..Does::default()
    };
    let said = answered(&does, &["a"]);
    assert_eq!(said[0].1, "fastgate stopped while it read the runs");
}
