//! What the graph says it would have done, from what it held before the run wrote into it.

use super::super::keeper::Keeper;
use super::super::looking::{Before, Looked};
use super::*;
use crate::declared::Stamps;
use fastgate_graph::Trouble;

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
            marks: Some(1),
            files: files(self.root(), Arc::default()),
            purpose: Purpose::Decides,
            here_only: false,
            max_age: None,
        }
    }

    /// What `question` gets in a run of its own.
    pub(super) fn reply(&self, question: Question) -> Reply {
        let run = self.run(99);
        match run.answer(question, (&self.fixture.store, &ReadFiles::default())) {
            Ok(answer) => Reply::Proved(Box::new(answer.proved)),
            Err(reply) => reply,
        }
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

pub(super) fn proved(reply: Reply) -> Proved {
    match reply {
        Reply::Proved(proved) => *proved,
        other => panic!("{other:?}"),
    }
}

pub(super) fn unproved(why: &str) -> Reply {
    Reply::Unproved(why.to_owned())
}

#[test]
fn a_green_of_the_same_work_would_have_answered() {
    let case = Case::new();
    case.keep(1, case.row("one", End::Green));
    let proved = proved(case.reply(case.question("one")));
    assert_eq!(
        (proved.run.as_str(), &proved.built),
        ("run-1", &Built::OneWay)
    );
    let other = case.reply(case.question("two"));
    assert_eq!(other, unproved("it holds no result of this work"));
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
        assert_eq!(case.reply(question), unproved(why));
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
    assert_eq!(reply, Reply::Unknown(why.into()));
    lives.finish(Vec::new());
    proved(case.reply(case.question("one")));
}

/// What a run writes says nothing of what it could have reused.
#[test]
fn what_a_graph_said_counts_for_nothing_once_it_was_begun_anew() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let question = case.question("one");
    let mut keeper = Keeper::open(found(&case.graph, RunNumbers::new("two", "two")), &|_| {})
        .expect("the graph");
    let said = keeper.before(&question.work).expect("an answer");
    let Before::Known(known, life) = said else {
        panic!("the graph is there");
    };
    let graph = Graph::open(&case.graph).expect("the graph");
    graph.begin_anew(Duration::ZERO).expect("a new graph");
    let keeper = keeper.begin_anew(Trouble::Renewed);
    let looked = keeper.expect("the new graph").look(&question, known, life);
    let Ok(Looked::Said(reply)) = looked else {
        panic!("no reply");
    };
    let anew = "the run graph was begun anew".to_owned();
    assert_eq!(reply, Reply::Unknown(anew));
}
