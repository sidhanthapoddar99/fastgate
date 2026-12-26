//! A run that is killed between a start and its end. Each of these runs is a process of its own, and it
//! really is killed.

use super::super::numbers::Kind;
use super::asked::{proved, unproved};
use super::*;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};

/// What the process begins: the graph, the number of its run and what stands for the work of `t`, one
/// in each line. It cannot make the work itself, because each home has a key of its own.
const BEGINS: &str = "FG_GRAPH_BEGINS";
const BEGAN: &str = "it has begun";
const NOT_ENDED: &str = "another run of this work has not ended yet";
const LOST: &str = "this work failed, or its run was lost, since its last green";

/// Does nothing but as the process of a run.
#[test]
fn begins_and_waits() {
    let Ok(begins) = std::env::var(BEGINS) else {
        return;
    };
    let lines: Vec<_> = begins.lines().collect();
    let [graph, number, work, scope] = lines[..] else {
        panic!("{begins}");
    };
    let print = |bytes: &str| Print(u128::from_str_radix(bytes, 16).unwrap().to_be_bytes());
    let work = Work {
        scope: Scope {
            kind: Kind::Test,
            name: "t".into(),
            print: print(scope),
        },
        print: print(work),
    };
    let run = Case::in_graph(graph.into()).run(number.parse().unwrap());
    run.start(&work);
    println!("{BEGAN}");
    // The test that started it kills it, or is gone itself.
    let _ = std::io::stdin().read(&mut [0]);
}

struct Runs(Child);

impl Runs {
    /// The run with this number, which has begun the work over `text`.
    fn of(case: &Case, number: u64, text: &str) -> Self {
        let (_, own) = module_path!().split_once("::").unwrap();
        let work = case.work(text).0;
        let [work, scope] = [work.print, work.scope.print].map(|it| u128::from_be_bytes(it.0));
        let begins = format!("{}\n{number}\n{work:x}\n{scope:x}", case.graph.display());
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            &format!("{own}::begins_and_waits"),
            "--nocapture",
        ]);
        command.env(BEGINS, begins);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut run = command.spawn().expect("a process");
        let mut out = BufReader::new(run.stdout.take().unwrap());
        let mut said = String::new();
        while !said.contains(BEGAN) {
            assert_ne!(out.read_line(&mut said).unwrap(), 0, "it ended: {said}");
        }
        // Without a reader the process would end.
        run.stdout = Some(out.into_inner());
        Self(run)
    }

    fn kill(mut self) {
        self.0.kill().and_then(|()| self.0.wait()).expect("killed");
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        // One that a test left, because it failed.
        let _ = self.0.kill().and_then(|()| self.0.wait());
    }
}

impl Case {
    fn asks(&self, text: &str) -> Result<Proved, Reply> {
        self.reply(self.question(text))
    }

    fn open(&self, text: &str) -> Vec<u64> {
        let open = self.known(text).expect("a known work").open;
        open.iter().map(|open| open.run).collect()
    }
}

/// The green from before the kill never answers again. That of the next run does.
#[test]
fn a_killed_run_leaves_its_work_open_until_the_next_one_begins() {
    let case = Case::new();
    for text in ["one", "two"] {
        case.ran(1, text, End::Green).unwrap();
    }
    let run = Runs::of(&case, 7, "one");
    assert_eq!(
        case.asks("one").unwrap_err(),
        Reply::Unknown(NOT_ENDED.into())
    );
    run.kill();
    // Whoever asks for other work and starts none does not even look.
    proved(case.asks("two"));
    assert_eq!(case.open("one"), [7]);
    assert_eq!(case.ran(2, "two", End::Green), Ok(()));
    assert!(case.open("one").is_empty());
    assert_eq!(case.asks("one").unwrap_err(), unproved(LOST));
    assert_eq!(case.ran(3, "one", End::Green), Ok(()));
    proved(case.asks("one"));
}

#[test]
fn whoever_finds_the_work_of_a_killed_run_ends_it() {
    let case = Case::new();
    let first = Runs::of(&case, 6, "one");
    assert_eq!(
        case.asks("one").unwrap_err(),
        Reply::Unknown(NOT_ENDED.into())
    );
    first.kill();
    let none = "this work failed or its run was lost, and it has no result since";
    assert_eq!(case.asks("one").unwrap_err(), unproved(none));
    case.ran(1, "one", End::Green).unwrap();
    Runs::of(&case, 7, "one").kill();
    assert_eq!(case.asks("one").unwrap_err(), unproved(LOST));
    assert!(case.open("one").is_empty());
}

/// Another run ends well meanwhile. It may have been lucky, as long as nobody knows what this one
/// sees.
#[test]
fn a_run_that_lives_is_never_taken_for_a_killed_one() {
    let case = Case::new();
    let (lives, killed) = (Runs::of(&case, 7, "one"), Runs::of(&case, 8, "one"));
    killed.kill();
    assert_eq!(case.ran(9, "one", End::Green), Ok(()));
    assert_eq!(case.open("one"), [7]);
    assert_eq!(
        case.asks("one").unwrap_err(),
        Reply::Unknown(NOT_ENDED.into())
    );
    lives.kill();
    assert_eq!(case.asks("one").unwrap_err(), unproved(LOST));
    assert_eq!(case.ran(10, "one", End::Green), Ok(()));
    proved(case.asks("one"));
}

/// The workers of one gate bear its number.
#[test]
fn a_run_lives_while_one_of_its_processes_does() {
    let case = Case::new();
    let (lives, killed) = (Runs::of(&case, 7, "one"), Runs::of(&case, 7, "two"));
    killed.kill();
    assert_eq!(case.ran(8, "three", End::Green), Ok(()));
    assert_eq!((case.open("one"), case.open("two")), (vec![7], vec![7]));
    lives.kill();
    assert_eq!(case.ran(9, "three", End::Green), Ok(()));
    assert_eq!((case.open("one"), case.open("two")), (vec![], vec![]));
}

/// A power cut can take the sign of a run and leave what it began. That work would never answer again.
#[test]
fn an_attempt_whose_run_left_no_sign_ends_when_somebody_meets_it() {
    let case = Case::new();
    let _lives = Runs::of(&case, 9, "two");
    for text in ["one", "two"] {
        Runs::of(&case, 7, text).kill();
    }
    let signs = fs::read_dir(case.graph.join("1-runs")).unwrap();
    for sign in signs.map(|sign| sign.unwrap()) {
        if sign
            .file_name()
            .to_string_lossy()
            .starts_with("0000000000000007.")
        {
            fs::remove_file(sign.path()).unwrap();
        }
    }
    assert_eq!(case.ran(8, "one", End::Green), Ok(()));
    assert_eq!(case.asks("one").unwrap_err(), unproved(LOST));
    assert_eq!(case.ran(10, "one", End::Green), Ok(()));
    proved(case.asks("one"));
    assert_eq!(
        case.asks("two").unwrap_err(),
        Reply::Unknown(NOT_ENDED.into())
    );
    assert_eq!(case.open("two"), [9]);
}

#[test]
fn a_run_that_ends_leaves_no_file_and_one_that_starts_nothing_makes_none() {
    let case = Case::new();
    // Beside them lies the lock of the folder, where the system has none for a folder itself.
    let signs = || {
        let all = fs::read_dir(case.graph.join("1-runs")).unwrap();
        let names = all.map(|entry| entry.unwrap().file_name());
        let signs = names.filter(|name| !name.to_string_lossy().starts_with('.'));
        signs.count()
    };
    let run = case.run(1);
    let row = case.row("one", End::Green);
    run.start(&row.work);
    assert_eq!(signs(), 1);
    assert_eq!(run.finish(vec![row]).remove(0).kept, Ok(()));
    assert_eq!(signs(), 0);
    fs::remove_dir_all(case.graph.join("1-runs")).unwrap();
    proved(case.asks("one"));
    assert!(!case.graph.join("1-runs").exists());
}
