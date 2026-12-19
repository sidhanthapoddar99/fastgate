//! Two landings at once: the second waits for the lease, then merges onto the first.

use crate::fixture::{Repo, git};
use fastgate_merge::{Driver, GateVerdict, merge};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

/// A driver that tells the test each line it says and each gate it starts, and holds its gate
/// until the test lets it go.
struct Signalling {
    events: Sender<String>,
    release: Option<Receiver<()>>,
}

impl Driver for Signalling {
    fn say(&mut self, line: &str) {
        self.events.send(line.to_owned()).unwrap();
    }

    fn gate(&mut self, _checkout: &Path, commit: &str) -> GateVerdict {
        self.events.send(format!("gate {commit}")).unwrap();
        if let Some(release) = &self.release {
            release.recv().unwrap();
        }
        GateVerdict::Passed
    }

    fn interrupted(&self) -> bool {
        false
    }
}

#[test]
fn two_landings_started_together_land_one_after_the_other() {
    let repo = Repo::new();
    let first = repo.commit_in(&repo.slot, "first.txt", "1\n", "the first branch");
    let other = repo.main.parent().unwrap().join("other");
    git(
        &repo.main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            other.to_str().unwrap(),
        ],
    );
    let second = repo.commit_in(&other, "second.txt", "2\n", "the second branch");

    let (first_events, first_heard) = channel();
    let (let_go, release) = channel();
    let request = repo.request("feature");
    let one = std::thread::spawn(move || {
        let mut driver = Signalling {
            events: first_events,
            release: Some(release),
        };
        merge(&request, &mut driver)
    });
    wait_for(&first_heard, "gate ");

    let (second_events, second_heard) = channel();
    let request = repo.request("second");
    let two = std::thread::spawn(move || {
        let mut driver = Signalling {
            events: second_events,
            release: None,
        };
        merge(&request, &mut driver)
    });
    let waiting = wait_for(&second_heard, "waiting for the merge lease");
    assert!(
        waiting.contains("fastgate merge feature into main"),
        "{waiting}"
    );

    let_go.send(()).unwrap();
    let one = one.join().unwrap();
    let two = two.join().unwrap();
    assert!(
        one.stop.is_none() && two.stop.is_none(),
        "{:?} {:?}",
        one.stop,
        two.stop
    );
    assert_eq!(one.report.landed.as_deref(), Some(first.as_str()));
    let landed = two.report.landed.expect("the second landed");
    assert_eq!(repo.tip("main"), landed);
    let merge = two
        .report
        .merge_commit
        .expect("the second merged onto the first");
    assert_eq!(merge, landed);
    assert_eq!(
        git(&repo.main, &["rev-parse", &format!("{merge}^1")]),
        first
    );
    assert_eq!(
        git(&repo.main, &["rev-parse", &format!("{merge}^2")]),
        second
    );
}

/// The first event that starts with `start`, after any others.
fn wait_for(events: &Receiver<String>, start: &str) -> String {
    loop {
        let event = events.recv().expect("the landing ended before saying it");
        if event.starts_with(start) {
            return event;
        }
    }
}
