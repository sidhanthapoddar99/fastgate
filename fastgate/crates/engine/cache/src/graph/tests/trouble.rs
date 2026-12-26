//! A graph that is broken, one of another version, and a disk without room.

use super::asked::{proved, unproved};
use super::*;
use fastgate_graph::{How, NewDetail, Piece, Start};

impl Case {
    /// The graph's files with this ending, each with its path.
    fn files(&self, ending: &str) -> Vec<PathBuf> {
        let all = fs::read_dir(&self.graph).unwrap();
        let all = all.map(|entry| entry.unwrap().path());
        all.filter(|path| path.extension().is_some_and(|it| it == ending))
            .collect()
    }

    fn put_aside(&self) -> usize {
        fs::read_dir(self.graph.join("1-spoiled")).map_or(0, Iterator::count)
    }
}

fn break_from(path: &Path, at: usize) {
    let mut bytes = fs::read(path).unwrap();
    assert!(bytes.len() > at, "{path:?} has {} bytes", bytes.len());
    bytes[at..].iter_mut().for_each(|byte| *byte ^= 0x55);
    fs::write(path, bytes).unwrap();
}

/// The run goes on with a new graph. One line says so, and the next run has nothing to say.
#[test]
fn a_graph_that_is_found_broken_is_begun_anew_with_one_line() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    let log = case.files("log").remove(0);
    break_from(&log, 0);
    assert_eq!(case.ran(2, "two", End::Green), Ok(()));
    let said = case.said();
    let [line] = &said[..] else {
        panic!("{said:?}");
    };
    assert!(line.starts_with(log.to_str().unwrap()), "{line}");
    assert!(line.ends_with(", so it was begun anew"), "{line}");
    assert_eq!(case.put_aside(), 1);
    assert_eq!(
        case.reply(case.question("one")).unwrap_err(),
        unproved("it holds no result of this work")
    );
    proved(case.reply(case.question("two")));
    assert_eq!((case.said(), case.put_aside()), (said, 1));
}

/// It breaks under a run that has it open. What the run tells from then on is in the new one.
#[test]
fn a_graph_that_breaks_under_a_run_is_begun_anew_with_one_line() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    Graph::open(&case.graph).unwrap().fold(&|| false).unwrap();
    let run = case.run(2);
    run.red(&case.work("two").0.scope);
    let pack = case.files("pack").remove(0);
    break_from(&pack, 4096);
    let row = case.row("one", End::Green);
    run.start(&row.work);
    assert_eq!(run.finish(vec![row]).remove(0).kept, Ok(()));
    let said = case.said();
    assert!(
        said.len() == 1 && said[0].ends_with(", so it was begun anew"),
        "{said:?}"
    );
    assert!(case.put_aside() > 1);
    proved(case.reply(case.question("one")));
}

/// A later version may say more in a detail, or something else.
#[test]
fn a_result_with_a_detail_of_another_version_does_not_answer() {
    let case = Case::new();
    case.ran(1, "one", End::Green).unwrap();
    proved(case.reply(case.question("one")));
    let known = case.known("one").expect("the work");
    let mut outcome = known.proofs[0].outcome.clone();
    let mut graph = Graph::open(&case.graph).unwrap();
    let origin = outcome.details.iter_mut();
    let origin = origin.max_by_key(|(says, _)| *says == 5).expect("a detail");
    let (version, bytes) = graph.detail(origin.1).unwrap();
    let detail = NewDetail {
        print: Print([9; 16]),
        version: version + 1,
        bytes,
    };
    let added = graph.add(&Piece {
        details: vec![detail],
        withdrawn: vec![known.name],
        ..Piece::default()
    });
    origin.1 = added.unwrap().details[0];
    let work = case.work("one").0;
    let start = Start {
        work: work.print,
        name: known.name,
        scope: work.scope.print,
        run: 1,
    };
    let added = graph.add(&Piece {
        starts: vec![start],
        ..Piece::default()
    });
    let end = fastgate_graph::End {
        attempt: added.unwrap().attempts[0],
        how: How::Judged(outcome),
    };
    let ends = vec![end];
    graph
        .add(&Piece {
            ends,
            ..Piece::default()
        })
        .unwrap();
    let reply = case.reply(case.question("one"));
    assert_eq!(
        reply.unwrap_err(),
        unproved("another version wrote its result")
    );
}

#[cfg(unix)]
mod full {
    use super::*;
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use std::process::Command;

    const GRAPH: &str = "FG_GRAPH_FULL";
    const FULL: &str = "the disk is full";

    /// Every write beyond the length of `file` fails from here on, or none.
    fn no_longer_than(file: Option<&Path>) {
        let now = getrlimit(Resource::Fsize);
        let len = file.map(|file| file.metadata().unwrap().len());
        let new = Rlimit {
            current: len.or(now.maximum),
            ..now
        };
        setrlimit(Resource::Fsize, new).unwrap();
    }

    impl Case {
        /// Such a run finds cases that the graph does not know.
        fn finds_new_cases(&self, number: u64, text: &str, end: End) -> Result<(), String> {
            let run = self.run(number);
            let cases = (0..20).map(|n| format!("case {n} of run {number}"));
            let names = CaseNames {
                passed: cases.collect(),
                skipped: Vec::new(),
            };
            let row = Row {
                found: Things::cases(&names),
                ..self.row(text, end)
            };
            run.start(&row.work);
            run.finish(vec![row]).remove(0).kept
        }
    }

    /// A process of its own, because the limit holds for all of its threads. The system refuses the
    /// writes, as it does on a disk without room.
    #[test]
    fn a_full_disk_costs_rows_and_nothing_else() {
        let Ok(graph) = std::env::var(GRAPH) else {
            let case = Case::new();
            let (_, own) = module_path!().split_once("::").expect("a module");
            let test = format!("{own}::a_full_disk_costs_rows_and_nothing_else");
            // The signal that comes with such a write would end it.
            let mut command = Command::new("sh");
            command.args(["-c", "trap '' XFSZ; exec \"$0\" \"$@\""]);
            command.arg(std::env::current_exe().unwrap());
            command.args(["--exact", &test, "--nocapture"]);
            let ended = command.env(GRAPH, &case.graph).output().unwrap();
            assert!(ended.status.success(), "{ended:?}");
            return;
        };
        let case = Case::in_graph(graph.into());
        for text in ["one", "two"] {
            case.ran(1, text, End::Green).unwrap();
        }
        no_longer_than(Some(&case.files("log")[0]));
        let first = (2..10_000).find(|n| {
            let kept = case.finds_new_cases(*n, &format!("text {n}"), End::Green);
            kept.inspect_err(|why| assert_eq!(why, FULL)).is_err()
        });
        let last = format!("text {}", first.expect("a full disk"));
        let known = case.known(&last).expect("its start had room");
        assert_eq!((known.open, known.proofs), (vec![], vec![]));
        assert_eq!(case.answers("one").len(), 1);

        // What ends a green has room, also when the cases of its run have none.
        let red = case.finds_new_cases(1, "one", End::Red);
        assert_eq!(red, Err(FULL.into()));
        let known = case.known("one").expect("the work");
        assert_eq!((known.open, known.proofs), (vec![], vec![]));
        let run = case.run(1);
        let row = case.row("two", End::Green);
        // Short names use up what is left, and then a start has no room for its own.
        let one_is_refused = (0..10_000_u128).any(|n| {
            let mut work = row.work.clone();
            work.scope.name = format!("new {n}");
            work.print = Print(n.to_be_bytes());
            work.scope.print = work.print;
            run.start(&work);
            !case.said().is_empty()
        });
        assert!(one_is_refused);
        run.red(&row.work.scope);
        assert_eq!(run.finish(vec![row]).remove(0).kept, Err(FULL.into()));
        assert_eq!(case.answers("two"), []);
        let said = case.said();
        assert!(said.len() == 1 && said[0].contains(FULL), "{said:?}");

        no_longer_than(None);
        for text in ["one", "two", &last] {
            assert_eq!(case.finds_new_cases(20_000, text, End::Green), Ok(()));
            assert_eq!(case.answers(text).len(), 1, "{text}");
        }
        assert_eq!(case.said(), said);
    }
}
