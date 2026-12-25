//! What answers a run that acts on the graph's word.

use super::asked::{files, unproved};
use super::holds::git;
use super::*;
use crate::declared::Stamps;
use crate::ordinary::{PassCounts, Results};
use sha2::{Digest, Sha256};
use std::num::NonZeroUsize;

impl Case {
    /// A green over `text` with all that a run needs to answer from it.
    fn told(&self, text: &str) -> Row {
        let counts = PassCounts {
            passed: NonZeroUsize::new(2).unwrap(),
            skipped: 1,
        };
        let verdict = Verdict {
            counts,
            cases: Some(self.store().verdict_cases(["a", "b"])),
            left_over: Vec::new(),
        };
        self.row(text, End::Green).with_verdict(verdict)
    }

    fn store(&self) -> &Results {
        &self.fixture.store
    }

    fn acts(&self, purpose: Purpose) -> Question {
        Question {
            purpose,
            ..self.question("one")
        }
    }

    /// What answers in a run of its own, whose looks know `known`.
    fn answer(&self, question: Question, known: &ReadFiles) -> Result<Answer, Reply> {
        self.run(99).answer(question, (self.store(), known))
    }
}

fn no(answer: Result<Answer, Reply>) -> Reply {
    answer.err().expect("no answer")
}

#[test]
fn a_green_answers_with_what_its_run_told_of_it() {
    let case = Case::new();
    case.keep(1, case.told("one"));
    let answer = case.answer(case.acts(Purpose::Decides), &ReadFiles::default());
    let answer = answer.unwrap_or_else(|why| panic!("{why:?}"));
    let counts = answer.verdict.counts;
    assert_eq!((counts.passed.get(), counts.skipped), (2, 1));
    let names = case.run(3).cases_of(&answer.proved).expect("names");
    assert_eq!((names.passed.len(), names.skipped.len()), (2, 1));
    // A run may take over what it proved itself, such as a part of two targets.
    let own = case.run(1).answer(
        case.acts(Purpose::Decides),
        (case.store(), &ReadFiles::default()),
    );
    assert!(own.is_ok_and(|own| own.is(&answer)));
}

/// A graph that has grown too large is made anew once a day, and the next run has nothing to do again.
#[test]
fn the_newest_green_answers_from_a_graph_that_was_made_anew() {
    let case = Case::new();
    git(case.root(), &["init", "-q"]);
    case.keep(1, case.told("one"));
    case.run(2).here(case.over(), vec![case.work("one").0]);
    let graph = Graph::open(&case.graph).expect("the graph");
    let new = graph.begin_anew(Duration::ZERO).expect("a new graph");
    drop(new.expect("nobody is at it"));
    let answer = case.answer(case.acts(Purpose::Decides), &ReadFiles::default());
    let answer = answer.unwrap_or_else(|why| panic!("{why:?}"));
    let names = case.run(3).cases_of(&answer.proved).expect("names");
    assert_eq!((names.passed.len(), names.skipped.len()), (2, 1));
}

/// An older version writes no word of what a run needs.
#[test]
fn a_green_of_an_older_version_answers_nothing() {
    let case = Case::new();
    case.keep(1, case.row("one", End::Green));
    let why = "an older version wrote its result, which says too little to answer a run";
    let answer = case.answer(case.acts(Purpose::Decides), &ReadFiles::default());
    assert_eq!(no(answer), unproved(why));
    let compared = case.reply(case.question("one"));
    assert!(
        matches!(compared, Reply::Proved(_)),
        "it is one all the same"
    );
}

/// It can have seen a failure that it has not told yet. A run that took the answer before is told of
/// that failure when it comes.
#[test]
fn an_attempt_that_is_not_over_stops_a_new_answer_and_not_one_from_before() {
    let case = Case::new();
    case.keep(1, case.told("one"));
    let other = case.run(2);
    other.start(&case.work("one").0);
    let ask = |purpose| case.answer(case.acts(purpose), &ReadFiles::default());
    let why = "another run of this work has not ended yet";
    assert_eq!(no(ask(Purpose::Decides)), Reply::Unknown(why.to_owned()));
    assert!(ask(Purpose::Confirms).is_ok());
    other.red(&case.work("one").0.scope);
    assert!(ask(Purpose::Confirms).is_err());
}

/// A run asks once for all that it is about to rest on.
#[test]
fn a_run_hears_of_each_of_its_answers_at_one_moment_whether_it_still_counts() {
    let case = Case::new();
    let answers = ["one", "two", "three"].map(|text| {
        case.keep(1, case.told(text));
        let question = Question {
            purpose: Purpose::Decides,
            ..case.question(text)
        };
        let answer = case.answer(question, &ReadFiles::default());
        answer.unwrap_or_else(|why| panic!("{why:?}"))
    });
    let all: Vec<_> = answers.iter().collect();
    let run = case.run(2);
    assert_eq!(run.accept(&all), [true; 3]);
    let other = case.run(3);
    other.start(&case.work("one").0);
    assert_eq!(run.accept(&all), [true; 3], "nobody saw a failure yet");
    other.red(&case.work("two").0.scope);
    assert_eq!(run.accept(&all), [true, false, true]);
    other.withdraw(false, "t");
    assert_eq!(run.accept(&all), [false; 3]);
}

#[test]
fn a_graph_that_does_not_answer_in_time_answers_nothing() {
    let case = Case::new();
    let slow = case.beside(Duration::from_millis(20), |_| {
        std::thread::sleep(Duration::from_millis(400));
        Ok(None)
    });
    let known = ReadFiles::default();
    for _ in 0..2 {
        let answer = slow.answer(case.acts(Purpose::Decides), (case.store(), &known));
        let why = "the run graph did not answer".to_owned();
        assert_eq!(no(answer), Reply::Unknown(why));
    }
    assert_eq!(case.said().len(), 1);
}

/// Each look reads the disk anew, and a file that did not change since the last run is not read
/// again.
#[test]
fn each_look_finds_a_file_beside_the_work_as_it_is_then() {
    let case = Case::new();
    let built = case.compiled("built.txt", "one");
    let path = case.root().join("built.txt");
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(old).unwrap();
    case.keep(1, case.told("one").rests_on(case.root(), [&built], []));
    let known = ReadFiles::default();
    let ask = || {
        let files = files(case.root(), Arc::new(Stamps::default()));
        let question = Question {
            files,
            ..case.acts(Purpose::Decides)
        };
        case.answer(question, &known)
    };
    let answer = ask().unwrap_or_else(|why| panic!("{why:?}"));
    assert_eq!(answer.artifacts.len(), 1);
    fs::write(&path, "two").unwrap();
    let Reply::Unproved(why) = no(ask()) else {
        panic!("it is known");
    };
    assert!(
        why.contains("built.txt") && why.contains("changed"),
        "{why}"
    );
    fs::write(&path, "one").unwrap();
    assert!(ask().is_ok());
}

/// Where the build folder decides which build a run takes, a green of the group's build answers while
/// each file that says so is as it was, and only in that checkout.
#[test]
fn a_green_of_a_held_build_answers_while_the_folder_holds_it() {
    let case = Case::new();
    let group = || Built::Group(b"these".to_vec());
    let sign = case.root().join("sign");
    let holds = |text: &str| std::fs::write(&sign, text).unwrap();
    let signs = [(sign.clone(), Sha256::digest("held").into())];
    let green = Row {
        built: group(),
        ..case.told("one")
    };
    case.keep(1, green.held_by(case.root(), &signs));
    let asks = || Question {
        builds: Builds {
            sure: vec![Built::Alone],
            if_held: vec![group()],
        },
        ..case.acts(Purpose::Decides)
    };
    let gone = "the build folder does not hold the build of its result any more";
    let known = ReadFiles::default();
    assert_eq!(no(case.answer(asks(), &known)), unproved(gone), "no file");
    holds("held");
    assert!(case.answer(asks(), &known).is_ok());
    holds("another build");
    assert_eq!(no(case.answer(asks(), &known)), unproved(gone));
    holds("held");
    let elsewhere = tempfile::tempdir().unwrap();
    let mut other = asks();
    other.files.root = elsewhere.path().to_owned();
    assert_eq!(no(case.answer(other, &known)), unproved(gone));
}
