//! Runs that build in one Cargo folder, which one of them can use at a time.

use super::*;
use crate::model::{Builds, Pace};

fn builds(run: &str, folder: &str, at: u64) -> Ticket {
    let mut ticket = suite(run, "p", at);
    ticket.builds = Some(Builds {
        folder: folder.into(),
        ended: PathBuf::from("/ended"),
        patience_ms: 60_000,
    });
    ticket
}

#[test]
fn a_run_waits_for_the_build_of_another_one_in_its_folder() {
    let held = [live(builds("first", "/a/target", 0), 8)];
    let waiting = vec![
        builds("same", "/a/target", 1),
        builds("other", "/b/target", 2),
        suite("free", "p", 3),
    ];
    let plan = run(&machine(), &held, waiting);
    let first = RunId::new("first").expect("id");
    assert_eq!(reason(&plan, "same"), Reason::Builds { run: first });
    // It holds nobody back, however long it has waited.
    let others = [("other".to_owned(), 8), ("free".to_owned(), 8)];
    assert_eq!(granted(&plan), others);
    let ended = [live(suite("first", "p", 0), 8)];
    let plan = run(&machine(), &ended, vec![builds("same", "/a/target", 1)]);
    assert_eq!(granted(&plan), [("same".to_owned(), 8)]);
}

/// The second one starts soon after the first, on the threads that the first left it.
#[test]
fn the_first_of_two_that_start_together_takes_its_part_and_builds() {
    let suites = ["a", "b"].iter().zip(0..).map(|(run, at)| {
        let mut ticket = builds(run, "/a/target", at);
        ticket.ask.threads_max = 24;
        ticket.pace = Pace::new(20_000, 240_000_000);
        ticket
    });
    let plan = run(&machine(), &[], suites.collect());
    assert_eq!(granted(&plan), [("a".to_owned(), 12)]);
    let first = RunId::new("a").expect("id");
    assert_eq!(reason(&plan, "b"), Reason::Builds { run: first });
}

#[test]
fn a_build_that_does_not_end_holds_a_run_only_for_a_time() {
    let mut ticket = builds("same", "/a/target", 1_000);
    ticket.lapse(60_999);
    assert!(ticket.builds.is_some());
    ticket.lapse(61_000);
    assert_eq!(ticket.builds, None);
}

/// The build that has the folder is its own, so it takes more threads while it builds.
#[test]
fn a_run_grows_while_it_builds() {
    let held = [live(builds("first", "/a/target", 0), 2)];
    assert_eq!(live_width(&machine(), &held, &held[0], 6), 6);
}
