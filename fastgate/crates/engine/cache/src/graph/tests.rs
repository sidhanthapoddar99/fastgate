use super::beside::{Folder, Found, Opens};
use super::*;
use crate::input::{InputKind, InputStamp, declared_input};
use crate::ordinary::tests::Fixture;
use crate::ordinary::{CaseNames, KeyedRun, VerdictKey, VerdictScope};
use fastgate_graph::{Graph, Print, Proof, RunGraph, State, Work as Known};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod answered;
mod asked;
mod ended;
mod holds;
mod lives;
mod lost;
mod masked;
mod programs;
mod trouble;

struct Case {
    fixture: Fixture,
    _temp: Option<tempfile::TempDir>,
    graph: PathBuf,
    said: Arc<Mutex<Vec<String>>>,
}

/// The graph in `folder`, for a run that has the secret `s3cret`.
fn found(folder: &Path, numbers: RunNumbers) -> Found {
    let masks = |name: &str| {
        let masked = name.replace("s3cret", "[redacted]");
        (masked != name).then_some(masked)
    };
    Found {
        folder: folder.to_owned(),
        numbers,
        masks: Box::new(masks),
    }
}

impl Case {
    fn new() -> Self {
        let temp = crate::test_temp::tempdir();
        Self {
            graph: temp.path().to_owned(),
            _temp: Some(temp),
            ..Self::in_graph(PathBuf::new())
        }
    }

    fn in_graph(graph: PathBuf) -> Self {
        Self {
            fixture: Fixture::new(),
            graph,
            _temp: None,
            said: Arc::default(),
        }
    }

    fn root(&self) -> &Path {
        self.fixture.root.path()
    }

    /// What a run with this number tells its graph.
    fn run(&self, number: u64) -> Beside {
        let folder = self.graph.clone();
        // A computer that is busy must not turn a test red.
        let numbers = RunNumbers {
            run: number,
            holder: number,
        };
        let opens = move |_| Ok(Some(found(&folder, numbers)));
        self.beside(Duration::from_secs(60), opens)
    }

    fn beside(
        &self,
        patience: Duration,
        opens: impl FnMut(Folder) -> Result<Option<Found>, String> + Send + 'static,
    ) -> Beside {
        let said = Arc::clone(&self.said);
        let says = Box::new(move |line: &str| said.lock().unwrap().push(line.to_owned()));
        Beside::within(patience, Box::new(opens) as Opens, says).expect("a thread")
    }

    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }

    /// The key of the target `t` that runs `action` over one file with this text.
    fn key(&self, action: &str, text: &str) -> VerdictKey {
        let root = self.root();
        fs::write(root.join("read.txt"), text).unwrap();
        let input = declared_input(root, root.join("read.txt"), InputKind::Content).unwrap();
        let scope = VerdictScope {
            root,
            common_git_dir: root,
            project_prefix: "",
        };
        let run = KeyedRun {
            action: &[OsString::from(action)],
            inputs: &[input],
            ..KeyedRun::default()
        };
        self.fixture.store.verdict_key(scope, "t", run)
    }

    fn work(&self, text: &str) -> (Work, VerdictKey) {
        let key = self.key("run", text);
        (self.fixture.store.graph_work(false, &key, &key), key)
    }

    fn row(&self, text: &str, end: End) -> Row {
        let (work, key) = self.work(text);
        let names = CaseNames {
            passed: vec!["a".into(), "b".into()],
            skipped: vec!["later".into()],
        };
        let origin = Origin {
            run: "run-1".into(),
            work: Some(1),
            evidence: None,
            checkout: None,
        };
        let held = Things::held(self.root(), &key, (&[], &[]), &Facts::default());
        let found = (held, Things::cases(&names), true);
        Row::new(
            (work, &key),
            end,
            (Asked::All, Built::OneWay),
            found,
            origin,
        )
        .with_verdict(Verdict {
            counts: crate::ordinary::PassCounts {
                passed: std::num::NonZeroUsize::new(2).unwrap(),
                skipped: 1,
            },
            cases: Some(self.fixture.store.verdict_cases(["a", "b"])),
            left_over: Vec::new(),
        })
    }

    /// Runs the work over `text` alone, as the run with this number.
    fn ran(&self, number: u64, text: &str, end: End) -> Result<(), String> {
        let run = self.run(number);
        let row = self.row(text, end);
        run.start(&row.work);
        if end != End::Green {
            run.red(&row.work.scope);
        }
        run.finish(vec![row]).remove(0).kept
    }

    fn known(&self, text: &str) -> Option<Known> {
        let (work, _) = self.work(text);
        let mut graph = Graph::open(&self.graph).expect("the graph");
        graph.find(&[work.print]).expect("an answer").remove(0)
    }

    /// The results that answer for the work over `text` now.
    fn answers(&self, text: &str) -> Vec<Proof> {
        let known = self.known(text);
        known.map_or_else(Vec::new, |known| known.answers(None).to_vec())
    }
}

/// What became of each row.
fn kept(written: Vec<Written>) -> Vec<(String, Result<(), String>)> {
    written.into_iter().map(|it| (it.name, it.kept)).collect()
}

#[test]
fn a_green_answers_for_the_same_work_until_that_work_fails() {
    let case = Case::new();
    assert_eq!(case.ran(1, "one", End::Green), Ok(()));
    let answers = case.answers("one");
    assert_eq!(answers.len(), 1);
    assert_eq!(
        (answers[0].outcome.run, answers[0].outcome.state),
        (1, State::Green)
    );
    assert!(case.answers("two").is_empty(), "other files");

    assert_eq!(case.ran(2, "one", End::Flaky), Ok(()));
    assert!(case.answers("one").is_empty(), "red once is red");
    assert_eq!(case.ran(3, "one", End::Green), Ok(()));
    assert_eq!(
        case.answers("one").len(),
        1,
        "a green after it counts again"
    );
    assert_eq!(case.said(), [""; 0]);
}

#[test]
fn a_green_whose_work_failed_in_another_run_meanwhile_is_not_kept() {
    let case = Case::new();
    let row = case.row("one", End::Green);
    let (one, two) = (case.run(1), case.run(2));
    one.start(&row.work);
    two.red(&row.work.scope);
    let written = one.finish(vec![row]).remove(0).kept;
    assert_eq!(written, Err("it failed elsewhere while it ran".into()));
    assert!(case.answers("one").is_empty());
}

/// A second row describes the files the first attempt created. It began at the same time.
#[test]
fn a_red_over_created_files_prevents_a_late_green() {
    let case = Case::new();
    let before = case.row("before", End::Green);
    let after = case.row("after", End::Green);
    let run = case.run(1);
    run.start(before.work());
    case.run(2).red(after.work().scope());
    run.start(after.work());
    run.finish(vec![before, after]);
    assert!(case.answers("after").is_empty());
    assert_eq!(case.answers("before").len(), 1);
}

/// The red is written at once, because a person is told of it before the run ends.
#[test]
fn a_failure_is_in_the_graph_before_its_run_ends() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let before = case.known("one").expect("known").last_red;
    let row = case.row("one", End::Red);
    let run = case.run(2);
    run.start(&row.work);
    let open = case.known("one").expect("known").open;
    assert_eq!(open.iter().map(|open| open.run).collect::<Vec<_>>(), [2]);
    run.red(&row.work.scope);
    assert!(case.known("one").expect("known").last_red > before);
}

#[test]
fn a_start_without_a_result_ends_with_its_run() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let (work, _) = case.work("one");
    let stopped = case.run(2);
    stopped.start(&work);
    stopped.start(&work);
    assert!(case.answers("one").is_empty(), "it can see a failure");
    assert_eq!(stopped.finish(Vec::new()), []);
    assert_eq!(case.answers("one").len(), 1, "it saw none");

    let failed = case.run(3);
    failed.start(&work);
    failed.red(&work.scope);
    case.ran(4, "one", End::Green).unwrap();
    assert_eq!(failed.finish(Vec::new()), []);
    let known = case.known("one").expect("known");
    assert!(
        known.open.is_empty() && known.proofs.is_empty(),
        "a failure without a result counts once more at the end of its run"
    );
}

/// The key of a check can move while that of its failures stays.
#[test]
fn a_result_of_another_work_than_the_one_that_began_is_not_kept() {
    let case = Case::new();
    let (began, ended) = (case.key("before", "one"), case.key("run", "one"));
    let work = |key| case.fixture.store.graph_work(true, key, &ended);
    let run = case.run(1);
    run.start(&work(&began));
    let row = Row {
        work: work(&ended),
        ..case.row("one", End::Green)
    };
    let why = "its files moved between its look and its start";
    let written = run.finish(vec![row]);
    assert_eq!(kept(written), [("t".to_owned(), Err(why.to_owned()))]);
}

#[test]
fn a_failure_over_unknown_files_takes_back_every_result_of_the_target() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    case.ran(2, "two", End::Green).unwrap();
    case.run(3).withdraw(true, "t");
    assert_eq!(
        case.answers("one").len(),
        1,
        "that was a check of this name"
    );
    case.run(3).withdraw(false, "t");
    assert!(case.answers("one").is_empty() && case.answers("two").is_empty());
}

/// Each of these is a wrong green when it is left out: a later run asks for one and gets the other.
#[test]
fn every_field_of_a_result_makes_another_proof() {
    let case = Case::new();
    let root = case.root();
    let stamp = |name: &str, text: &str| {
        let path = root.join(name);
        fs::write(&path, text).unwrap();
        InputStamp::compiled_file(path).unwrap().0
    };
    let (a, edited) = (stamp("a", "1"), stamp("a", "2"));
    let b = stamp("b", "1");
    let row = || case.row("one", End::Green);
    let names = |passed: &[&str], skipped: &[&str]| {
        let texts = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
        Things::cases(&CaseNames {
            passed: texts(passed),
            skipped: texts(skipped),
        })
    };
    let rows = [
        ("nothing", row()),
        ("another work", case.row("two", End::Green)),
        (
            "some packages",
            Row {
                asked: Asked::Some(b"one".to_vec()),
                ..row()
            },
        ),
        (
            "other packages",
            Row {
                asked: Asked::Some(b"two".to_vec()),
                ..row()
            },
        ),
        (
            "built alone",
            Row {
                built: Built::Alone,
                ..row()
            },
        ),
        (
            "built with a group",
            Row {
                built: Built::Group(b"one".to_vec()),
                ..row()
            },
        ),
        (
            "built with another",
            Row {
                built: Built::Group(b"two".to_vec()),
                ..row()
            },
        ),
        ("a file that the build read", row().rests_on(root, [&a], [])),
        ("another content", row().rests_on(root, [&edited], [])),
        ("another file", row().rests_on(root, [&b], [])),
        ("both", row().rests_on(root, [&a, &b], [])),
        ("a file that a test opened", row().rests_on(root, [], [&a])),
        (
            "a case less",
            Row {
                found: names(&["a"], &["later"]),
                ..row()
            },
        ),
        (
            "a case that was skipped",
            Row {
                found: names(&["a"], &["b", "later"]),
                ..row()
            },
        ),
        (
            "a list that is not whole",
            Row {
                complete: false,
                ..row()
            },
        ),
        (
            "one checkout only",
            Row {
                tied: Print([7; 16]),
                ..row()
            },
        ),
    ];
    for (at, (what, one)) in rows.iter().enumerate() {
        for (other, two) in &rows[at + 1..] {
            assert_ne!(one.proof(), two.proof(), "{what}, {other}");
        }
    }
    assert_eq!(row().proof(), row().proof());
    let questions = [&rows[0].1, &rows[2].1, &rows[3].1].map(Row::question);
    assert!(questions[0] != questions[1] && questions[1] != questions[2]);
    assert_eq!(
        rows[4].1.question(),
        questions[0],
        "nobody asks how it is built"
    );
}

/// The same files in another worktree are the same work and the same proof, unless the build read a
/// file beside the checkout, which another one has elsewhere.
#[test]
fn a_result_holds_in_every_checkout_unless_it_rests_on_a_file_beside_one() {
    let case = Case::new();
    let other = crate::test_temp::tempdir();
    let beside = crate::test_temp::tempdir();
    let stamp = |root: &Path| {
        fs::write(root.join("a"), "1").unwrap();
        InputStamp::compiled_file(root.join("a")).unwrap().0
    };
    let row =
        |root: &Path, stamp: &InputStamp| case.row("one", End::Green).rests_on(root, [stamp], []);
    let here = row(case.root(), &stamp(case.root()));
    let there = row(other.path(), &stamp(other.path()));
    assert_eq!((here.proof(), here.tied), (there.proof(), Print::ABSENT));
    let outside = stamp(beside.path());
    let (here, there) = (row(case.root(), &outside), row(other.path(), &outside));
    assert!(here.tied != Print::ABSENT && here.tied != there.tied);
    assert_ne!(here.proof(), there.proof());
}

#[test]
fn a_work_is_another_one_with_another_command_and_a_check_is_no_test() {
    let case = Case::new();
    let store = &case.fixture.store;
    let (run, other) = (case.key("run", "one"), case.key("other", "one"));
    let work = store.graph_work(false, &run, &run);
    assert_ne!(store.graph_work(false, &other, &other).print, work.print);
    assert_ne!(store.graph_work(true, &run, &run).print, work.print);
    // Two checks of the same files whose commands differ in what changes no finding.
    let (one, two) = (
        store.graph_work(true, &run, &run),
        store.graph_work(true, &other, &run),
    );
    assert!(one.print != two.print && one.scope == two.scope);
}

#[test]
fn what_a_result_says_can_be_read_again() {
    let case = Case::new();
    let root = case.root();
    fs::write(root.join("built"), "1").unwrap();
    let built = InputStamp::compiled_file(root.join("built")).unwrap().0;
    let input = |kind| {
        let stamp = declared_input(root, root.join("built"), kind).unwrap();
        stamp.relative_to(root)
    };
    let (tool, config) = (input(InputKind::Executable), input(InputKind::Content));
    let (_, key) = case.work("one");
    let row = Row {
        asked: Asked::Some(b"these".to_vec()),
        built: Built::Group(b"those".to_vec()),
        holds: Things::held(
            root,
            &key,
            (&[tool, config], &[root.join("built")]),
            &Facts::default(),
        ),
        ..case.row("one", End::Green)
    };
    let row = row.rests_on(root, [&built], []);
    let run = case.run(1);
    run.start(&row.work);
    let print = row.work.print;
    assert_eq!(kept(run.finish(vec![row])), [("t".to_owned(), Ok(()))]);

    let mut graph = Graph::open(&case.graph).expect("the graph");
    let known = graph
        .find(&[print])
        .expect("an answer")
        .remove(0)
        .expect("known");
    let outcome = &known.proofs[0].outcome;
    let mut list = |set| {
        let entries = graph.entries(set).expect("a list");
        let texts = entries.into_iter().map(|entry| {
            let (kind, text) = graph.text(entry.name).expect("a name");
            (entry.role, kind, String::from_utf8(text).unwrap())
        });
        texts.collect::<Vec<_>>()
    };
    let text = |role: Role, text: &str| (role as u8, 1, text.to_owned());
    let reads = [Role::Config, Role::BuiltFrom].map(|role| text(role, "built"));
    assert_eq!(list(outcome.reads), reads);
    let found = list(outcome.found.expect("a list").names);
    let cases = [(32, 6, "a"), (32, 6, "b"), (33, 6, "later")];
    assert_eq!(
        found,
        cases.map(|(role, kind, text)| (role, kind, text.to_owned()))
    );
    let mut said = outcome.details.iter().map(|(says, detail)| {
        let (_, bytes) = graph.detail(*detail).expect("a detail");
        (*says, bytes)
    });
    let (says, parts) = said.next().expect("the key's parts");
    let parts: std::collections::BTreeMap<String, String> = serde_json::from_slice(&parts).unwrap();
    assert_eq!((says, parts), (1, key.parts));
    let more: Vec<_> = said.map(|(says, bytes)| (says, bytes.len())).collect();
    assert_eq!(more, [(5, 40), (2, 5), (3, 11), (8, 120), (4, 49)]);
}

#[test]
fn a_graph_that_can_not_be_opened_costs_a_run_one_line() {
    let case = Case::new();
    let row = case.row("one", End::Red);
    let ways: [(&str, Opens); 2] = [
        ("no folder", Box::new(|_| Err("no folder".into()))),
        (
            "the run graph broke off",
            Box::new(|_| panic!("a fault in the code")),
        ),
    ];
    for (why, opens) in ways {
        let run = case.beside(Duration::from_secs(60), opens);
        run.start(&row.work);
        run.red(&row.work.scope);
        let written = run.finish(vec![row.clone()]);
        assert_eq!(kept(written), [("t".to_owned(), Err(why.to_owned()))]);
        assert_eq!(std::mem::take(&mut *case.said.lock().unwrap()), [why]);
    }
}

/// Such as one in which nothing ran but a target that always runs.
#[test]
fn a_run_that_told_nothing_opens_no_graph() {
    let case = Case::new();
    let run = case.beside(Duration::from_secs(60), |_| Err("opened".into()));
    assert!(run.finish(Vec::new()).is_empty());
    assert_eq!(case.said(), Vec::<String>::new());
}

#[test]
fn a_run_waits_once_for_a_graph_that_does_not_answer() {
    let case = Case::new();
    let row = case.row("one", End::Green);
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let folder = case.graph.clone();
    let run = case.beside(Duration::from_millis(50), move |_| {
        waits.recv().expect("the test lets it go on");
        Ok(Some(found(&folder, RunNumbers::new("one", "one"))))
    });
    run.start(&row.work);
    let since = std::time::Instant::now();
    for _ in 0..1_000 {
        run.red(&row.work.scope);
    }
    let written = run.finish(vec![row.clone()]);
    assert!(
        since.elapsed() < Duration::from_secs(25),
        "a thousand waits take 50 s"
    );
    assert_eq!(
        kept(written),
        [("t".to_owned(), Err("the run graph did not answer".into()))]
    );
    let line = "the run graph did not answer in time, so the run goes on without it";
    assert_eq!(case.said(), [line]);
    go_on.send(()).unwrap();
}

/// Another process started the graph over. The attempts of before mean nothing there, and a failure
/// still has to count.
#[test]
fn a_graph_that_was_begun_anew_gets_the_failures_and_no_results() {
    let case = Case::new();
    let row = case.row("one", End::Green);
    let run = case.run(1);
    run.start(&row.work);
    let graph = Graph::open(&case.graph).expect("the graph");
    graph.begin_anew(Duration::ZERO).expect("a new graph");
    assert_eq!(case.ran(2, "one", End::Green), Ok(()));
    assert_eq!(case.answers("one").len(), 1);
    run.red(&row.work.scope);
    assert!(case.answers("one").is_empty(), "it failed after that green");
    let written = run.finish(vec![row]).remove(0).kept;
    assert_eq!(written, Err("the run graph does not know its start".into()));
    assert_eq!(case.said(), [""; 0], "nothing is wrong with the graph");
}
