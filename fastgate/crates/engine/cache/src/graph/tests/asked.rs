//! Which results can answer a question.

use super::*;
use crate::declared::Stamps;

impl Case {
    /// Asks for the whole work over `text`, which is built in one way only.
    pub(super) fn question(&self, text: &str) -> Question {
        Question {
            work: self.work(text).0,
            asked: vec![Asked::All],
            builds: Builds {
                sure: vec![Built::OneWay],
                if_held: Vec::new(),
            },
            files: files(self.root(), Arc::default()),
            purpose: Purpose::Decides,
            here_only: false,
            max_age: None,
        }
    }

    /// What `question` gets in a run of its own.
    pub(super) fn reply(&self, question: Question) -> Result<Proved, Reply> {
        self.run(99)
            .answer(question, (&self.fixture.store, &ReadFiles::default()))
            .map(|answer| answer.proved)
    }

    /// Writes `row` in the run with this number.
    pub(super) fn keep(&self, number: u64, row: Row) {
        let run = self.run(number);
        run.start(&row.work);
        assert_eq!(run.finish(vec![row]).remove(0).kept, Ok(()));
    }

    pub(super) fn compiled(&self, name: &str, text: &str) -> InputStamp {
        let path = self.root().join(name);
        fs::write(&path, text).unwrap();
        InputStamp::compiled_file(path).unwrap().0
    }
}

pub(super) fn files(root: &Path, stamps: Arc<Stamps>) -> Files {
    Files::new(&fastgate_base::path::canonical(root).unwrap(), stamps)
}

pub(super) fn proved(reply: Result<Proved, Reply>) -> Proved {
    reply.expect("a verified result")
}

pub(super) fn unproved(why: &str) -> Reply {
    Reply::Unproved(why.to_owned())
}

#[test]
fn a_green_of_the_same_work_answers() {
    let case = Case::new();
    let mut row = case.row("one", End::Green);
    // A file held in the key of an older run needs no new check beside the work.
    row.holds.0.insert((
        Role::LegacyConfig,
        crate::graph::numbers::Kind::File,
        b"config".to_vec(),
    ));
    case.keep(1, row);
    let reads = case.answers("one")[0].outcome.reads;
    let entries = Graph::open(&case.graph).unwrap().entries(reads).unwrap();
    assert_eq!(entries[0].role, 1);
    let proved = proved(case.reply(case.question("one")));
    assert_eq!(
        (proved.run.as_str(), &proved.built),
        ("run-1", &Built::OneWay)
    );
    let other = case.reply(case.question("two"));
    assert_eq!(
        other.unwrap_err(),
        unproved("it holds no result of this work")
    );
}

#[test]
fn a_question_makes_no_graph() {
    let case = Case::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let note = Arc::clone(&asked);
    let run = case.beside(Duration::from_secs(60), move |folder| {
        note.lock().unwrap().push(folder);
        Ok(None)
    });
    run.prepare();
    let answer = run.answer(
        case.question("one"),
        (&case.fixture.store, &ReadFiles::default()),
    );
    assert_eq!(answer.err(), Some(unproved("there is no run graph yet")));
    assert!(run.finish(Vec::new()).is_empty());
    let asked = asked.lock().unwrap();
    assert!(asked.iter().all(|it| *it == Folder::IfThere), "{asked:?}");
}

#[test]
fn a_result_that_does_not_fit_says_why() {
    let fits = |_: &Case, row| row;
    let all = |_: &Case, question| question;
    type Change<T> = fn(&Case, T) -> T;
    let ways: [(&str, Change<Row>, Change<Question>); 7] = [
        (
            "its result is of other packages or cases",
            |_, row| Row {
                asked: Asked::Some(b"one".to_vec()),
                ..row
            },
            all,
        ),
        (
            "its result does not name all that it found",
            |_, row| Row {
                complete: false,
                ..row
            },
            all,
        ),
        (
            "its result is of another build of the tests",
            |_, row| Row {
                built: Built::Group(b"one".to_vec()),
                ..row
            },
            |_, question| Question {
                builds: Builds {
                    sure: vec![Built::Alone, Built::Group(b"two".to_vec())],
                    if_held: Vec::new(),
                },
                ..question
            },
        ),
        (
            "nobody knows whether the build folder still holds the build of its result",
            |_, row| Row {
                built: Built::Group(b"one".to_vec()),
                ..row
            },
            |_, question| Question {
                builds: Builds {
                    sure: vec![Built::Alone],
                    if_held: vec![Built::Group(b"one".to_vec())],
                },
                ..question
            },
        ),
        (
            "its result holds in another checkout alone",
            |_, row| Row {
                tied: Print([7; 16]),
                ..row
            },
            all,
        ),
        (
            "this work failed, or its run was lost, since its last green",
            |case, row| {
                case.ran(1, "one", End::Red).unwrap();
                Row {
                    end: End::Red,
                    ..row
                }
            },
            all,
        ),
        (
            "every result of its name was taken back",
            fits,
            |case, question| {
                case.run(2).withdraw(false, "t");
                question
            },
        ),
    ];
    for (why, row, question) in ways {
        let case = Case::new();
        case.keep(1, row(&case, case.row("one", End::Green)));
        let question = question(&case, case.question("one"));
        assert_eq!(case.reply(question).unwrap_err(), unproved(why));
    }
}

/// Whether the run behind it lives is not known here, so nothing is compared.
#[test]
fn an_attempt_without_an_end_leaves_the_question_open() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let lives = case.run(2);
    lives.start(&case.work("one").0);
    let why = "another run of this work has not ended yet";
    let reply = case.reply(case.question("one"));
    assert_eq!(reply.unwrap_err(), Reply::Unknown(why.into()));
    lives.finish(Vec::new());
    proved(case.reply(case.question("one")));
}

/// A list number from the old graph cannot name cases in its replacement.
#[test]
fn what_a_graph_said_counts_for_nothing_once_it_was_begun_anew() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let run = case.run(2);
    let answer = run
        .answer(
            case.question("one"),
            (&case.fixture.store, &ReadFiles::default()),
        )
        .unwrap_or_else(|why| panic!("{why:?}"));
    let graph = Graph::open(&case.graph).expect("the graph");
    drop(
        graph
            .begin_anew(Duration::ZERO)
            .expect("a new graph")
            .expect("no writers"),
    );
    assert_eq!(run.accept(&[&answer]), [false]);
    assert!(run.cases_of(&answer.proved).is_none());
}

/// A stop says nothing against the work. So no failure is named, and no earlier green goes.
#[test]
fn a_work_that_was_only_stopped_says_so() {
    let case = Case::new();
    let run = case.run(1);
    run.start(&case.work("one").0);
    assert!(run.finish(Vec::new()).is_empty());
    let reply = case.reply(case.question("one")).unwrap_err();
    assert!(reply.was_stopped(), "{reply:?}");
    let why = reply.reason(None).expect("a reason");
    assert!(why.starts_with("it was stopped before it ended"), "{why}");
}
