use super::tokens::Tokens;
use super::*;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_queue::run_table::Grant;
use fastgate_schedule::run_table::{Ask, Next, Table, Takes};
use std::path::Path;

const GIB: u64 = 1 << 30;
const ANY: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};

/// A run with `memory`, whose table lies in memory: the test's folder stands for that.
fn turns(memory: u64) -> (tempfile::TempDir, Folder, Turns) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let place = Place {
        run: &run,
        memory: Some(dir.path()),
    };
    let turns = open(place, Allowance { memory, most: None }, 8).expect("made");
    (dir, run, turns)
}

/// What a process leaves that gives the run `slots` threads, charges its build, which has one job, for
/// the jobs that this brings, and is killed before it says that the build has them. Gives how many
/// those are.
fn killed_while_it_widens(dir: &Path, slots: u32) -> u32 {
    let path = dir.join(".rust-build-turn").join("table.json");
    let table: Table =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("a table");
    let wider = Ask::Width { slots: Some(slots) };
    let (mut table, _) = table.next("", wider).expect("an answer");
    let more = table.jobs().expect("a build that can change") - 1;
    table.tells(more);
    std::fs::write(&path, serde_json::to_vec(&table).expect("text")).expect("written");
    more
}

/// Cargo's side of the pipe of `build`: takes at most `tokens`, as its compilers do.
fn compilers(build: &Grant) -> Tokens {
    let folder = build.tokens().and_then(Path::parent).expect("a pipe");
    Tokens::of(folder)
}

/// The tokens follow the table: a wider run adds some, and a narrower one takes those that no
/// compiler has. What a compiler has stays charged until it puts it back.
#[test]
fn the_tokens_of_a_build_follow_the_threads_of_its_run() {
    let (_dir, _run, turns) = turns(64 * GIB);
    turns.width(Some(1)).unwrap();
    let build = in_line(&turns, "a", 0).ready(16, 0).unwrap().expect("free");
    assert_eq!(build.jobs(), Some(1));
    let cargo = compilers(&build);
    assert_eq!(cargo.take(9).unwrap(), 0, "its one job is Cargo's own");
    assert_eq!(turns.width(Some(8)), Ok(8));
    assert_eq!(cargo.take(5).unwrap(), 5, "five compilers start");
    assert_eq!(turns.width(Some(2)), Ok(6), "two tokens were free");
    assert_eq!(cargo.take(9).unwrap(), 0);
    cargo.add(3).unwrap();
    assert_eq!(turns.width(None), Ok(3), "three compilers ended");
    cargo.add(2).unwrap();
    assert_eq!(turns.width(None), Ok(2));
    assert_eq!(cargo.take(9).unwrap(), 1, "one for its second job");
    assert_eq!(build.end_build(), Ok(8));
}

/// As the run narrows from eight threads to two, the new memory lets a second job
/// start at once. Applying memory first leaves the build at one job until the next ask.
#[test]
fn a_build_in_a_narrower_run_still_gets_the_new_memory() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
    assert_eq!(build.jobs(), Some(1));
    let allowance = Allowance {
        memory: 12 * GIB,
        most: None,
    };
    let held = turns.fund(2, allowance).unwrap();
    let tokens = compilers(&build).take(8).unwrap();
    let most = build.end_build().unwrap();
    assert_eq!((held, tokens, most), (2, 1, 2));
}

/// Tokens that cannot be added are no jobs: the memory and the threads are free for others at once.
#[test]
fn a_build_that_gets_no_tokens_is_not_charged_for_them() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(3)).unwrap();
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
    std::fs::remove_file(build.tokens().expect("a pipe")).unwrap();
    assert_eq!(turns.width(Some(8)), Ok(3));
    assert_eq!(turns.width(None), Ok(3));
    let rest = turns.launch(("b", 1), ANY, (13 * GIB, None)).unwrap();
    rest.expect("all but three jobs are free").end().unwrap();
    assert_eq!(build.end_build(), Ok(3));
}

/// A process was killed after it charged the build for seven more jobs and before it gave them. Nobody
/// can tell whether the build has them, so their memory stays charged until it ends. They keep none
/// of the threads that the run gives back.
#[test]
fn jobs_that_a_killed_process_did_not_give_keep_no_thread() {
    for given in [0, 7] {
        let (dir, _run, turns) = turns(17 * GIB + GIB / 2);
        turns.width(Some(1)).unwrap();
        let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
        assert_eq!(killed_while_it_widens(dir.path(), 8), 7);
        let cargo = compilers(&build);
        cargo.add(given).unwrap();
        assert_eq!(turns.width(None), Ok(1));
        assert_eq!(cargo.take(9).unwrap(), given, "nobody gives them again");
        assert_eq!(turns.width(Some(2)), Ok(1));
        let case = turns.launch(("b", 1), ANY, (6 * GIB, None)).unwrap();
        assert!(case.is_none(), "the build may use that memory");
        // What comes back is free again.
        cargo.add(given).unwrap();
        turns.width(None).unwrap();
        let case = turns.launch(("b", 1), ANY, (6 * GIB, None)).unwrap();
        assert_eq!(case.is_some(), given > 0);
        case.map(Grant::end).transpose().unwrap();
        turns.no_launch(("b", 1)).unwrap();
        build.end().unwrap();
        let next = in_line(&turns, "c", 2).ready(8, 0).unwrap().expect("free");
        assert_eq!((next.jobs(), turns.width(Some(8))), (Some(2), Ok(8)));
        next.end().unwrap();
    }
}

/// A process was killed after it gave the build seven jobs and before it said so. They keep no thread,
/// so none is subtracted when the run gets narrower and takes them back.
#[test]
fn jobs_that_keep_no_thread_give_none_back() {
    let (dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(3)).unwrap();
    let cases = ["b", "c"].map(|name| turns.launch((name, 1), ANY, (GIB / 2, None)).unwrap());
    turns.width(Some(1)).unwrap();
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
    let more = killed_while_it_widens(dir.path(), 8);
    compilers(&build).add(more).unwrap();
    assert!(more >= 3, "{more}");
    assert_eq!(turns.width(Some(2)), Ok(3), "two cases and one job run");
    for case in cases {
        case.expect("free").end().unwrap();
    }
    assert_eq!(turns.width(None), Ok(1));
    build.end().unwrap();
}

/// The pipe of a build that keeps its jobs is gone before the build starts, and the next build has
/// its own.
#[test]
fn a_build_that_keeps_its_jobs_has_no_pipe() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(1)).unwrap();
    let mut build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
    let pipe = build.tokens().expect("a pipe").to_owned();
    turns.width(Some(3)).unwrap();
    build.keeps_its_jobs().unwrap();
    assert_eq!((build.jobs(), build.tokens()), (Some(3), None));
    assert!(!pipe.exists());
    assert_eq!(turns.width(Some(8)), Ok(3));
    assert_eq!(build.end_build(), Ok(3));
    let next = in_line(&turns, "b", 1).ready(8, 0).unwrap().expect("free");
    assert_eq!((next.jobs(), next.tokens()), (Some(8), Some(&*pipe)));
    next.end().unwrap();
}

/// A killed Cargo takes the tokens of its compilers along. They go with its build, so the next one
/// gets every job and the memory is whole. Its pipe is gone too, for whoever reads the run's folder.
#[test]
fn a_killed_build_takes_no_job_from_the_next_one() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().expect("free");
    assert_eq!(build.jobs(), Some(8));
    let pipe = build.tokens().expect("a pipe").to_owned();
    // A program that outlives its build still has the pipe open.
    let held = std::fs::File::options().read(true).write(true).open(&pipe);
    let held = held.expect("open");
    assert_eq!(compilers(&build).take(7).unwrap(), 7);
    build.end().unwrap();
    assert!(!pipe.exists());
    let next = in_line(&turns, "b", 1)
        .ready(8, 0)
        .unwrap()
        .expect("free again");
    assert_eq!(next.jobs(), Some(8));
    assert_eq!(compilers(&next).take(9).unwrap(), 7, "a pipe of its own");
    drop(held);
    next.end().unwrap();
    let all = turns.launch(("c", 2), ANY, (17 * GIB, None)).unwrap();
    all.expect("all of it is back").end().unwrap();
}

/// The first grant after the machine reserve, before and after leaving a case beside Cargo.
#[test]
fn cold_build_jobs_follow_the_memory_left_for_compilation() {
    for (gib, alone, shared) in [(8, 3, 2), (32, 11, 10), (123, 35, 34)] {
        let room = gib * GIB * 4 / 5;
        let (_dir, _run, turns) = turns(room.min(4 * GIB + room / 2));
        turns.width(Some(64)).unwrap();
        for (only, expected) in [(true, alone), (false, shared)] {
            let mut line = in_line(&turns, "a", 0).alone(only);
            let build = line.ready(64, 0).unwrap().expect("free");
            assert_eq!(build.jobs(), Some(expected), "{gib} GiB, alone {only}");
            build.end().unwrap();
        }
    }
}

/// The same build gets fewer jobs when the suite beside it suddenly takes more memory.
#[test]
fn a_suite_memory_spike_removes_the_extra_compiler_jobs() {
    let (_dir, _run, turns) = turns(18 * GIB);
    turns.width(Some(16)).unwrap();
    for (bytes, expected) in [(GIB, 10), (8 * GIB, 4)] {
        let suite = fastgate_queue::run_table::Suite {
            place: 1,
            slots: 1,
            processes: 1,
            each: bytes,
            passes: false,
        };
        assert_eq!(turns.suite("suite", suite).unwrap(), Ok(1));
        let build = in_line(&turns, "a", 0).ready(16, 0).unwrap().expect("free");
        assert_eq!(build.jobs(), Some(expected));
        build.end().unwrap();
        turns.settle("suite", None).unwrap();
    }
}

/// 16.8 GiB is the first grant on a computer with 32 GiB, just above the room that lowers the price.
#[test]
fn the_jobs_told_before_a_build_are_the_ones_it_gets() {
    for (memory, counts) in [
        (84 * GIB / 5, [11, 10]),
        (16 * GIB, [10, 7]),
        (8 * GIB, [4, 3]),
    ] {
        let (_dir, _run, turns) = turns(memory);
        turns.width(Some(16)).unwrap();
        for (alone, expected) in [true, false].into_iter().zip(counts) {
            let told = first_jobs(Allowance { memory, most: None }, 16, alone);
            let mut line = in_line(&turns, "a", 0).alone(alone);
            let build = line.ready(16, 0).unwrap().expect("free");
            assert_eq!(
                (Some(told), told),
                (build.jobs(), expected),
                "{memory} alone {alone}"
            );
            build.end().unwrap();
        }
    }
}

#[test]
fn a_returned_token_pays_down_running_jobs_before_another_can_start() {
    use std::io::Write;
    let (_dir, _run, turns) = turns(64 * GIB);
    turns.width(Some(4)).unwrap();
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().unwrap();
    let cargo = compilers(&build);
    assert_eq!(cargo.take(3).unwrap(), 3);
    assert_eq!(turns.width(Some(2)), Ok(4));
    let path = build.tokens().unwrap().with_extension("back");
    let back = std::fs::OpenOptions::new().write(true).open(path);
    let Ok(mut back) = back else {
        build.end().unwrap();
        panic!("returned jobs need a separate pipe");
    };
    back.write_all(b"+++").unwrap();
    let supply = std::fs::File::open(build.tokens().unwrap()).unwrap();
    let mut fds = [rustix::event::PollFd::new(
        &supply,
        rustix::event::PollFlags::IN,
    )];
    let timeout = std::time::Duration::from_secs(3).try_into().unwrap();
    assert_eq!(rustix::event::poll(&mut fds, Some(&timeout)), Ok(1));
    let acquired = cargo.take(3).unwrap();
    let held = turns.width(None).unwrap();
    build.end().unwrap();
    assert_eq!((acquired, held), (1, 2));
}

/// Only the owner holds the other ends. Its disappearance cannot leave
/// a tool waiting for a byte that no process can ever write.
#[test]
fn the_tool_sees_eof_when_the_owner_of_the_build_goes_away() {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let (_dir, _run, turns) = turns(64 * GIB);
    turns.width(Some(1)).unwrap();
    let build = in_line(&turns, "a", 0).ready(8, 0).unwrap().unwrap();
    let path = build.tokens().unwrap();
    let mut read = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .unwrap();
    let mut write = std::fs::OpenOptions::new()
        .write(true)
        .open(path.with_extension("back"))
        .unwrap();
    build.end().unwrap();
    // A process that another test starts has a copy of both ends until its exec.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while read
        .read(&mut [0])
        .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
    {
        assert!(std::time::Instant::now() < end, "the end is still open");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(read.read(&mut [0]).unwrap(), 0);
    assert_eq!(
        write.write(b"+").unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

/// Only the coordinator handles job returns for a command. The child gets
/// pipe descriptors, so the shared table file and its lock are unnecessary.
#[test]
fn a_command_returns_tokens_without_a_file_per_turn() {
    let dir = tempfile::tempdir().unwrap();
    let room = Allowance {
        memory: 2 * GIB,
        most: None,
    };
    let build = command(dir.path(), room, 4, 8).unwrap();
    let folder = build.tokens().unwrap().parent().unwrap().to_path_buf();
    let files = || {
        std::fs::read_dir(&folder)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.unwrap();
                entry
                    .file_type()
                    .unwrap()
                    .is_file()
                    .then(|| entry.file_name())
            })
            .collect::<Vec<_>>()
    };
    let cargo = compilers(&build);
    assert_eq!(cargo.take(1).unwrap(), 1);
    assert_eq!(build.turns.width(Some(1)), Ok(2));
    build
        .turns
        .recycle(1, |_| panic!("one job still owed"))
        .unwrap();
    assert_eq!(build.turns.width(None), Ok(1));
    assert_eq!(build.turns.width(Some(7)), Ok(7));
    let recorded = files();
    assert_eq!(build.end_build(), Ok(7));
    assert!(recorded.is_empty(), "wrote {recorded:?}");
}
