#![cfg(unix)]

//! Many processes share one home.
//!
//! The main test: fifteen writers wait behind a barrier, then create a fresh home at once, across
//! three projects, each replacing its own file and one contended file and writing one batch of rows
//! a round. A reader runs from before the home exists. One more process, the victim, spills an
//! uncommitted transaction of about 4 MiB into the WAL and pauses in the middle of replacing a file;
//! the reader makes a full pass while it is paused, then it is killed. Three writers are killed in the
//! middle of their loop, each kill confirmed by the signal, with an integrity check after each. No
//! read may see half a file, a file vanish, half a batch, a gap in a writer's rounds, the killed
//! transaction or a broken store.
//!
//! `open_kills` kills processes inside `Home::open`, the switch to WAL, the migration and a large
//! commit; `upgrade` has two processes upgrade one old store at once.
//!
//! The processes are this test binary run again with `child_process` selected, so no extra binary
//! is needed. Every wait has a deadline, and a guard kills and reaps the children on any failure.
//! What a power cut does is not tested: a killed process leaves its writes in the system's cache.

mod checks;
mod children;
mod open_kills;
mod payload;
mod procs;
mod reader;
mod run;
mod upgrade;

use std::path::PathBuf;
use std::time::Duration;

const WRITERS: u32 = 15;
const ROUNDS: u32 = 20;
const ROWS: u32 = 25;
/// Writers killed in the middle of their loop.
const KILLED: [u32; 3] = [2, 7, 11];
/// The rounds a writer that will be killed would run: far more than it gets to.
const KILLED_ROUNDS: u32 = 1000;
const VICTIM: u32 = 99;
/// Rows of 2 KiB the victim never commits: about 4 MiB, far more than its 8-page cache.
const VICTIM_ROWS: u32 = 2000;
/// The least the WAL must grow under the victim's own transaction.
const SPILLED: u64 = 1 << 20;
const PROJECTS: [&str; 3] = ["alpha", "beta", "gamma"];
const SHARED_PROJECT: &str = "alpha";
const GO: &str = "go";
const ROLE: &str = "FG_TEST_ROLE";
const ID: &str = "FG_TEST_ID";
const ROOT: &str = "FG_TEST_HOME";
const DEADLINE: Duration = Duration::from_secs(120);

/// The entry point of every child process. Run alone, with no role, it does nothing.
#[test]
#[ignore = "run only as a child of the tests in this file"]
fn child_process() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).expect("FG_TEST_HOME"));
    let id = || std::env::var(ID).expect("id").parse().expect("a number");
    match role.as_str() {
        "writer" => children::writer(&root, id()),
        "victim" => children::victim(&root),
        "opener" => children::opener(&root, id()),
        "committer" => children::committer(&root),
        "upgrader" => children::upgrader(&root),
        other => panic!("unknown role {other}"),
    }
}

#[test]
fn fifteen_writers_three_killed_mid_loop_and_one_killed_mid_write() {
    let mut run = run::Run::start();
    let grown = run.victim_paused();
    run.kill(VICTIM);
    run.kill_writers_mid_loop();
    let took = run.finish();
    let seen = run.seen.lock().expect("lock");
    assert!(seen.faults.is_empty(), "a reader saw: {:#?}", seen.faults);
    assert!(
        seen.file_reads > 0 && seen.store_reads > 0,
        "the reader read nothing"
    );
    assert!(grown >= SPILLED, "the victim's WAL grew only {grown} bytes");
    checks::final_state(&run.root);
    eprintln!(
        "{WRITERS} writers, {} killed mid-loop, {took:?}; victim WAL growth {grown} bytes; \
         {} passes, {} file reads, {} store reads",
        KILLED.len(),
        seen.passes,
        seen.file_reads,
        seen.store_reads
    );
}
