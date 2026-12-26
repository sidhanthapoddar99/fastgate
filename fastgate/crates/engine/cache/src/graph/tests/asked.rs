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
            evidence: None,
            marks: Some(1),
            files: files(self.root(), Arc::default()),
            purpose: Purpose::Compares,
            here_only: false,
            max_age: None,
        }
    }

    /// What `question` gets in a run of its own.
    pub(super) fn reply(&self, question: Question) -> Reply {
        let run = self.run(99);
        run.look(question);
        replied(&run)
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

fn replied(run: &Beside) -> Reply {
    run.replies().remove("t").expect("a reply")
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
    let (_, key) = case.work("one");
    let mut pass = key.clone();
    pass.parts.insert("tools".into(), "one".into());
    let side = PassSide::new(&pass, &key);
    case.keep(1, case.row("one", End::Green).with_pass(side.clone()));
    let proved = proved(case.reply(case.question("one")));
    assert_eq!(
        (proved.run.as_str(), &proved.built),
        ("run-1", &Built::OneWay)
    );
    assert_eq!((proved.parts, proved.pass), (key.parts, Some(side)));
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
    run.look(case.question("one"));
    assert_eq!(replied(&run), unproved("there is no run graph yet"));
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
fn a_reply_is_from_before_the_run_wrote_anything_of_that_work() {
    let case = Case::new();
    let work = case.work("one").0;
    let none = |run: &Beside| {
        run.look(case.question("one"));
        run.start(&work);
        // The look at the files of a target after its start comes too late.
        run.look(case.question("one"));
        assert_eq!(replied(run), unproved("it holds no result of this work"));
    };
    let first = case.run(1);
    case.run(7).start(&case.work("another").0);
    none(&first);
    first.finish(vec![case.row("one", End::Green)]);

    let writes: [fn(&Beside, &Work); 3] = [
        Beside::start,
        |run, work| run.red(&work.scope),
        |run, _| run.withdraw(false, "t"),
    ];
    for write in writes {
        let case = Case::new();
        case.ran(1, "one", End::Green).unwrap();
        // The thread has no moment to look before the run goes on.
        let (go_on, waits) = std::sync::mpsc::channel::<()>();
        let folder = case.graph.clone();
        let run = case.beside(Duration::from_secs(60), move |_| {
            waits.recv().expect("the test lets it go on");
            Ok(Some(found(&folder, RunNumbers::new("2", "2"))))
        });
        run.prepare();
        run.look(case.question("one"));
        let writer = run.clone();
        let of = case.work("one").0;
        let writes = std::thread::spawn(move || write(&writer, &of));
        go_on.send(()).unwrap();
        writes.join().unwrap();
        assert_eq!(proved(replied(&run)).run, "run-1");
    }
}

/// Its numbers mean other files, lists and details in the new one.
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

/// Another process of the same run may have written it a moment ago.
#[test]
fn a_result_of_the_same_run_is_none_that_it_could_have_reused() {
    let case = Case::new();
    case.keep(99, case.row("one", End::Green));
    let reply = case.reply(case.question("one"));
    assert_eq!(reply, unproved("only this run has a result of it"));
}

#[test]
fn a_result_answers_only_over_the_files_that_its_build_read() {
    let case = Case::new();
    let root = case.root();
    let built = case.compiled("built", "1");
    let evidence = case.fixture.store.evidence(root, [&built]);
    let row = case.row("one", End::Green).rests_on(root, [&built], []);
    let row = Row {
        origin: Origin {
            evidence: Some(evidence),
            ..row.origin.clone()
        },
        ..row
    };
    case.keep(1, row);
    let ask = |evidence| Question {
        evidence,
        ..case.question("one")
    };
    proved(case.reply(ask(None)));
    fs::write(root.join("built"), "2").unwrap();
    let why = "`built` is not as its result saw it";
    assert_eq!(case.reply(ask(None)), unproved(why));
    assert_eq!(case.reply(ask(Some(evidence + 1))), unproved(why));
    // The passes have just looked at the same files, so nobody looks again.
    proved(case.reply(ask(Some(evidence))));
}

/// The passes looked at the file when it was still the old one.
#[test]
fn what_the_passes_saw_of_a_file_counts_and_not_what_it_is_later() {
    let case = Case::new();
    let root = case.root();
    let built = case.compiled("built", "1");
    let row = case.row("one", End::Green).rests_on(root, [&built], []);
    case.keep(1, row);
    let stamps = Stamps::default();
    let real = fastgate_base::path::canonical(root).unwrap();
    let cell = stamps.cell(&real, real.join("built"), InputKind::CompiledBytes);
    cell.get_or_init(|| Ok(built.clone()));
    fs::write(root.join("built"), "2").unwrap();
    let question = |stamps| Question {
        files: files(root, stamps),
        ..case.question("one")
    };
    proved(case.reply(question(Arc::new(stamps))));
    let later = case.reply(question(Arc::default()));
    assert_eq!(later, unproved("`built` is not as its result saw it"));
}

/// What a process of the run may have written says nothing of the files that the passes looked at.
/// Windows does not say when a file changed, so there the question stays open for each file that no
/// look had read.
#[cfg(unix)]
#[test]
fn a_file_that_changed_after_the_question_leaves_it_open_once_the_run_has_started() {
    let case = Case::new();
    let root = case.root();
    let built = case.compiled("built", "1");
    let row = case.row("one", End::Green).rests_on(root, [&built], []);
    case.keep(1, row);
    let reply = |at| {
        let question = case.question("one");
        let files = Files {
            at,
            ..question.files.clone()
        };
        let run = case.run(2);
        run.start(&case.work("another").0);
        run.look(Question { files, ..question });
        let reply = replied(&run);
        run.finish(Vec::new());
        reply
    };
    proved(reply((i64::MAX, 0)));
    let why = "`built` may have changed since the run looked at its passes";
    assert_eq!(reply((0, 0)), Reply::Unknown(why.into()));
}

#[test]
fn a_run_learns_which_cases_its_result_has_and_the_other_one_had_not() {
    let judge = |row: fn(Row) -> Row| {
        let case = Case::new();
        case.keep(1, case.row("one", End::Green));
        let run = case.run(2);
        run.look(case.question("one"));
        run.start(&case.work("one").0);
        let proved = proved(replied(&run));
        let row = row(case.row("one", End::Green)).beside(&proved);
        let written = run.finish(vec![row]).remove(0);
        written.others.expect("two lists")
    };
    assert_eq!(judge(|row| row), [""; 0]);
    let others = judge(|row| Row {
        found: Things::cases(&CaseNames {
            passed: vec!["a".into(), "later".into(), "new".into()],
            skipped: Vec::new(),
        }),
        ..row
    });
    let told = ["`later` ended another way", "`new` is new", "`b` is gone"];
    assert_eq!(others, told);
    let many = judge(|row| {
        let more = (0..20).map(|at| format!("more-{at}")).collect();
        let names = CaseNames {
            passed: more,
            skipped: Vec::new(),
        };
        Row {
            found: Things::cases(&names),
            ..row
        }
    });
    assert_eq!((many.len(), many[8].as_str()), (9, "and 15 more"));
}

/// The numbers of the old graph say nothing in the new one.
#[test]
fn a_graph_that_was_begun_anew_meanwhile_leaves_the_question_open() {
    let case = Case::new();
    case.keep(1, case.row("one", End::Green));
    let run = case.run(2);
    run.look(case.question("one"));
    let proved = proved(replied(&run));
    let graph = Graph::open(&case.graph).expect("the graph");
    graph.begin_anew(Duration::ZERO).expect("a new graph");
    run.look(case.question("one"));
    let anew = Reply::Unknown("the run graph was begun anew".into());
    assert_eq!(replied(&run), anew);
    let row = case.row("one", End::Green).beside(&proved);
    run.start(&row.work);
    let written = run.finish(vec![row]).remove(0);
    assert_eq!((written.kept, written.others), (Ok(()), None));
}

#[test]
fn what_the_passes_saw_between_two_keys_of_one_work() {
    let case = Case::new();
    let (_, key) = case.work("one");
    let side = |change: fn(&mut VerdictKey)| {
        let mut pass = key.clone();
        change(&mut pass);
        PassSide::new(&pass, &key)
    };
    let now = side(|_| {});
    assert_eq!(now.saw(&now), [""; 0]);
    let tools = side(|key| {
        key.parts.insert("tools".into(), "two".into());
    });
    assert_eq!(now.saw(&tools), ["another tools"]);
    let marked = side(|key| key.selector.push_str("-red"));
    assert_eq!(marked.saw(&now), ["a failure or a start since that result"]);
}
