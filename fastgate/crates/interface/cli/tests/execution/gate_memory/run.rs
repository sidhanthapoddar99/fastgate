//! `fastgate run` after a stop at its own memory limit.

use super::{COLD, MIB, TAKES, grants, project, project_with, said};
use crate::common::{Sample, document, guard_off};
use serde_json::Value;

/// What the first ask of these runs is when it is all that the machine has.
const ALL: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "512");

fn run(sample: &Sample, more: &[&str], first: (&str, &str)) -> (Value, i32) {
    let args = [&["run", "api.work", "--json"], more].concat();
    let out = sample.kept_command().args(args).envs([first]).output();
    document(&out.expect("the binary runs"))
}

#[test]
fn a_run_stopped_at_its_limit_asks_once_more_and_ends_green() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("memory=4096MiB", "300");
    let (doc, exit) = run(&sample, &[], COLD);
    assert_eq!(exit, 0, "{doc}");
    let [(cause, whole)] = said(&doc, "FG8038").try_into().expect("one line");
    let once_more = "the run was stopped at its memory limit of 256.0 MiB, so it asked once more, \
                     for at least 512.0 MiB";
    assert_eq!(cause, once_more);
    assert!(whole.contains("\"warning\""), "{whole}");
    let had: Vec<u64> = grants(&sample).iter().map(|(had, _)| had / MIB).collect();
    assert_eq!(had, [256, 512], "{doc}");
    assert_eq!(doc["fault"]["kind"], "stopped-with-room", "{doc}");
    assert_eq!(doc["fault"]["ask"], Value::Null, "no test asks anybody");
    crate::common::conforms(&sample, &["run"], &doc);
    // The pass of the second round counts as any other.
    let (doc, exit) = run(&sample, &[], COLD);
    assert_eq!(exit, 0, "{doc}");
    crate::common::assert_reused(&doc, &["api.work"]);
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    assert_eq!(doc["fault"], Value::Null, "{doc}");
}

/// There is no more memory for it, so it does less at once. What the second round used says how many
/// threads the next run gets.
#[test]
fn a_run_stopped_with_all_it_may_have_runs_once_more_on_half_its_threads() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let small = TAKES.replace("PARTS = 32", "if not once: asked = 1\nPARTS = 32");
    for (takes, next) in [(TAKES, 2), (small.as_str(), 4)] {
        let machine = "cpu=4 memory=512MiB";
        let sample = project_with("    parallel: true\n", machine, "200 each");
        sample.write("takes.py", takes);
        let (doc, exit) = run(&sample, &["--no-cache"], ALL);
        assert_eq!(exit, 0, "{doc}");
        let [(cause, _)] = said(&doc, "FG8038").try_into().expect("one line");
        let once_more = "the run was stopped at its memory limit of 512.0 MiB, about the most its \
                         limits allow, so it ran once more on at most 2 of its 4 threads";
        assert_eq!(cause, once_more);
        assert!(said(&doc, "FG8039").is_empty(), "{doc}");
        assert_eq!(doc["fault"], Value::Null, "the computer had no room: {doc}");
        let (doc, exit) = run(&sample, &["--no-cache"], ALL);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(
            said(&doc, "FG8039").len(),
            usize::from(next < 4),
            "{next}: {doc}"
        );
        let all = 512 * MIB;
        assert_eq!(grants(&sample), [(all, 4), (all, 2), (all, next)], "{doc}");
    }
}
