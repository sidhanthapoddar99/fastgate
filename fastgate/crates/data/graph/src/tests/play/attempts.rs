//! Attempts at the same thing that overlap. In each case a green comes in after a failure that its
//! attempt may have missed, and it must not answer.

use super::both::Both;
use super::make::{self, end, outcome, print, red, starts};
use crate::model::*;
use crate::{Graph, RunGraph};
use std::time::Duration;

/// One check that is asked in two ways: the whole of it, and with a filter. Two works, one scope.
struct Check {
    both: Both,
    reads: NameSet,
    full: Start,
    filtered: Start,
}

const FULL: &str = "all of it";
const FILTER: &str = "one case";

impl Check {
    fn new() -> Self {
        let mut both = Both::new();
        let names = make::names(&mut both, &["src/lib.rs", "tests"]);
        let reads = make::set(&mut both, 1, &names[..1]);
        let start = |work| Start {
            work: print(work, 0),
            name: names[1],
            scope: print("tests", 0),
            run: 0,
        };
        Self {
            reads,
            full: start(FULL),
            filtered: start(FILTER),
            both,
        }
    }

    fn start(&mut self, what: Start, run: u64) -> Attempt {
        self.both
            .add(&starts(&[Start { run, ..what }]))
            .expect("a start")
            .attempts[0]
    }

    fn judged(&mut self, attempt: Attempt, state: State) -> Added {
        let proof = Print::from_key(attempt.work.key() ^ 1);
        let how = How::Judged(outcome(state, proof, self.reads, 0));
        self.both.add(&end(attempt, how)).expect("an end")
    }

    /// Whether the work has an answer, asked in both ways that a run asks, now and after a fold.
    fn answers(&mut self, what: Start) -> bool {
        let before = self.asked(what);
        self.both.settle();
        assert_eq!(self.asked(what), before, "a fold changed the answer");
        before
    }

    fn asked(&mut self, what: Start) -> bool {
        let found = self.both.find(&[what.work]).expect("an answer").remove(0);
        let proof = Print::from_key(what.work.key() ^ 1);
        let chosen = Chosen {
            work: what.work,
            proof,
            asked: Print::ABSENT,
        };
        let accepted = self.both.accept(&[chosen]).expect("an answer")[0];
        let counts = found.as_ref().is_some_and(|work| !work.proofs.is_empty());
        assert_eq!(accepted, counts, "`accept` and `find` disagree");
        found.is_some_and(|work| !work.answers(None).is_empty())
    }

    fn green_now(&mut self) {
        for what in [self.full, self.filtered] {
            let attempt = self.start(what, 9);
            assert!(!self.asked(what), "it blocks while it runs");
            assert_eq!(self.judged(attempt, State::Green).refused, []);
        }
        assert!(self.answers(self.full));
        assert!(self.answers(self.filtered));
    }
}

/// A, B and C start in this order, B fails as `fail` says, and A and C end green after it.
fn three_attempts(fail: impl FnOnce(&mut Check, Attempt)) {
    let mut check = Check::new();
    let old = check.start(check.filtered, 1);
    check.judged(old, State::Green);
    let a = check.start(check.full, 2);
    let b = check.start(check.full, 3);
    let c = check.start(check.filtered, 4);
    fail(&mut check, b);
    assert_eq!(check.judged(c, State::Green).refused, [c]);
    assert_eq!(check.judged(a, State::Green).refused, [a]);
    assert!(!check.answers(check.full), "A or B answers");
    assert!(
        !check.answers(check.filtered),
        "C or the older green answers"
    );
    check.green_now();
}

#[test]
fn a_failure_that_a_retry_turned_green_ends_what_ran_beside_it() {
    three_attempts(|check, b| {
        check.judged(b, State::Flaky);
    });
}

#[test]
fn a_failure_counts_when_it_is_seen_and_not_when_its_attempt_ends() {
    three_attempts(|check, b| {
        check.both.add(&red(b.scope)).expect("a red");
        assert_eq!(check.judged(b, State::Green).refused, [b], "its own retry");
    });
}

#[test]
fn an_attempt_that_died_after_its_failure_ends_what_ran_beside_it() {
    three_attempts(|check, b| {
        check.both.add(&red(b.scope)).expect("a red");
        check.both.settle();
        check.both.add(&end(b, How::Lost)).expect("found dead");
    });
}

#[test]
fn an_attempt_that_died_silently_counts_as_a_failure_from_the_moment_it_is_found() {
    three_attempts(|check, b| {
        check.both.settle();
        check.both.add(&end(b, How::Lost)).expect("found dead");
    });
}

#[test]
fn a_green_that_started_before_a_failure_and_ends_after_it_does_not_answer() {
    let mut check = Check::new();
    let a = check.start(check.full, 1);
    let b = check.start(check.full, 2);
    check.judged(b, State::Red);
    assert_eq!(check.judged(a, State::Green).refused, [a]);
    assert!(!check.answers(check.full));
    check.green_now();
}

#[test]
fn an_open_attempt_stops_a_new_answer_and_ends_none_until_it_is_red() {
    let mut check = Check::new();
    let old = check.start(check.full, 1);
    check.judged(old, State::Green);
    let mine = check.start(check.filtered, 2);
    assert!(!check.answers(check.full), "another attempt is open");
    let chosen = Chosen {
        work: check.full.work,
        proof: Print::from_key(check.full.work.key() ^ 1),
        asked: Print::ABSENT,
    };
    assert_eq!(check.both.accept(&[chosen]).expect("an answer"), [true]);
    let same_run = check.start(check.filtered, 2);
    for attempt in [mine, same_run] {
        let stopped = end(attempt, How::Stopped);
        check.both.add(&stopped).expect("a stop");
    }
    assert!(check.answers(check.full), "a clean stop leaves nothing");
    let failed = check.start(check.filtered, 3);
    check.both.add(&red(failed.scope)).expect("a red");
    assert_eq!(check.both.accept(&[chosen]).expect("an answer"), [false]);
}

#[test]
fn a_withdrawn_name_has_no_proofs_and_a_late_green_does_not_bring_one_back() {
    let mut check = Check::new();
    let old = check.start(check.full, 1);
    check.judged(old, State::Green);
    let late = check.start(check.filtered, 2);
    let withdrawn = Piece {
        withdrawn: vec![check.full.name],
        ..Piece::default()
    };
    check.both.add(&withdrawn).expect("a withdrawal");
    assert_eq!(check.judged(late, State::Green).refused, [late]);
    assert!(!check.answers(check.full));
    assert!(!check.answers(check.filtered));
    check.green_now();
}

#[test]
fn an_attempt_ends_once() {
    let mut check = Check::new();
    let a = check.start(check.full, 1);
    check.both.add(&end(a, How::Stopped)).expect("a stop");
    assert_eq!(check.judged(a, State::Green).refused, [a]);
    check.both.add(&end(a, How::Lost)).expect("nothing");
    assert!(!check.answers(check.full));
    let b = check.start(check.full, 2);
    check.judged(b, State::Green);
    check.both.add(&end(b, How::Lost)).expect("nothing");
    assert!(check.answers(check.full), "it had ended before");
}

/// It holds nobody up while it waits, and counts from its own start once the word is there.
#[test]
fn a_green_that_waited_for_a_word_counts_from_its_start() {
    let mut check = Check::new();
    let waiting = |check: &mut Check, attempt: Attempt| {
        let proof = Print::from_key(attempt.work.key() ^ 1);
        let green = outcome(State::Green, proof, check.reads, 0);
        let waiting = check.both.graph.waiting(attempt, green);
        let same = Waiting::from_bytes(&waiting.to_bytes());
        assert_eq!(same.as_ref(), Some(&waiting));
        check.both.add(&end(attempt, How::Stopped)).expect("a stop");
        Piece {
            waited: vec![waiting],
            ..Piece::default()
        }
    };
    let a = check.start(check.full, 1);
    let word = waiting(&mut check, a);
    assert!(!check.answers(check.full), "nobody has given the word");
    assert_eq!(check.both.add(&word).expect("the word").refused, []);
    assert!(check.answers(check.full));

    for fail in [red(check.full.scope), {
        Piece {
            withdrawn: vec![check.full.name],
            ..Piece::default()
        }
    }] {
        let a = check.start(check.full, 2);
        let word = waiting(&mut check, a);
        check.both.add(&fail).expect("a failure");
        assert_eq!(check.both.add(&word).expect("the word").refused, [a]);
        assert!(!check.answers(check.full), "it may have missed the failure");
        check.green_now();
    }
    let a = check.start(check.full, 3);
    let word = waiting(&mut check, a);
    let b = check.start(check.filtered, 4);
    assert_eq!(check.both.add(&word).expect("the word").refused, []);
    check.judged(b, State::Red);
    assert!(!check.answers(check.full), "a failure after it ends it");
}

/// Its numbers mean other things in a graph that was begun anew meanwhile.
#[test]
fn a_green_that_waited_longer_than_its_graph_lived_is_refused() {
    let mut check = Check::new();
    let a = check.start(check.full, 1);
    let green = outcome(State::Green, print("proof", 1), check.reads, 0);
    let waited = vec![check.both.graph.waiting(a, green)];
    let folder = check.both.folder.path().to_owned();
    let old = Graph::open(&folder).expect("the graph");
    let new = old.begin_anew(Duration::ZERO).expect("a new graph");
    let mut new = new.expect("nobody is at it");
    // The same work with the same numbers.
    let names = make::names(&mut new, &["src/lib.rs", "tests"]);
    make::set(&mut new, 1, &names[..1]);
    let start = starts(&[check.full]);
    assert_eq!(new.add(&start).expect("a start").attempts, [a]);
    let word = Piece {
        waited,
        ..Piece::default()
    };
    assert_eq!(new.add(&word).expect("an answer").refused, [a]);
    let known = new.find(&[check.full.work]).expect("an answer").remove(0);
    assert_eq!(known.expect("the work").last, None);
}

/// Whoever outlives a run finds what it left, in the log and in the packs.
#[test]
fn a_run_that_is_gone_has_its_open_attempts_and_no_others() {
    let mut check = Check::new();
    let packed = check.start(check.full, 7);
    let of_another = check.start(check.full, 8);
    let ended = check.start(check.filtered, 7);
    check.judged(ended, State::Green);
    check.both.settle();
    let in_the_log = check.start(check.filtered, 7);
    let mut left = check.both.graph.open_of(7).expect("an answer");
    left.sort_by_key(|attempt| attempt.started);
    assert_eq!(left, [packed, in_the_log]);
    assert_eq!(
        check.both.graph.open_of(8).expect("an answer"),
        [of_another]
    );
    check.both.add(&end(packed, How::Stopped)).expect("an end");
    assert_eq!(
        check.both.graph.open_of(7).expect("an answer"),
        [in_the_log]
    );
}

#[test]
fn a_list_that_is_not_known_to_be_whole_proves_nothing() {
    let mut check = Check::new();
    for complete in [false, true] {
        let attempt = check.start(check.full, 1);
        let proof = Print::from_key(attempt.work.key() ^ 1);
        let found = Found {
            names: check.reads,
            complete,
        };
        let outcome = Outcome {
            found: Some(found),
            ..outcome(State::Green, proof, check.reads, 1)
        };
        let judged = end(attempt, How::Judged(outcome));
        check.both.add(&judged).expect("an end");
        assert_eq!(check.answers(check.full), complete);
    }
}
