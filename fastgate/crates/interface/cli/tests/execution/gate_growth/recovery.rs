//! The next stage has a new worker but the grant still says what lint handed back.
use super::{NAMES, hold_threads, queue_doc, started_count};
use crate::common::busy::{Running, piped, until_beside, until_beside_all};
use crate::common::{Sample, commit, fixture, guard_off};

enum Tests {
    Commands(&'static [&'static str]),
    Rust,
    Fixed,
}

fn project(lint: &[&str], tests: Tests, threads: u32) -> Sample {
    let mut body =
        String::from("paths: ['**']\nlint: false\nformat: false\ntypecheck: false\ncustom:\n");
    for name in lint {
        body.push_str(&format!(
            "  l{name}: {{ type: lint, run: [sh, worker, l{name}], reads: [], limit: 20s }}\n"
        ));
    }
    let checks = match tests {
        Tests::Commands(names) => names,
        Tests::Fixed => &["a"][..],
        Tests::Rust => {
            body.push_str("language: rust\ntest: { unit: { programs: [lib] } }\n");
            &[]
        }
    };
    for name in checks {
        body.push_str(&format!(
            "  {name}: {{ type: test, run: [sh, worker, {name}], reads: [], limit: 12s }}\n"
        ));
    }
    let ignored = "/*.tmp\n/*-started\n/finish-*\n/waiter-*\n/go\n/target\n";
    let sample = Sample::with_config(&[("boundaries/api.yaml", &body), (".fastignore", ignored)]);
    if matches!(tests, Tests::Rust) {
        super::rust_cases(&sample);
    }
    sample.machine(&format!("cpu={threads} memory=16384MiB"));
    sample.write(".gitignore", ignored);
    sample.write(
        "worker",
        r#"case "$1" in
la) end=finish-lint ;;
l*) end=finish-others ;;
*) end=finish-tests ;;
esac
echo "$FASTGATE_LEASE_THREADS" > "$1.tmp"
mv "$1.tmp" "$1-started"
while [ ! -e "$end" ]; do sleep 0.02; done
"#,
    );
    commit(sample.dir.path(), "a run that gives back during lint");
    sample
}

fn after_lint(tests: Tests) -> (Sample, Running, Running) {
    with_peer(&NAMES, tests, 4)
}

fn with_peer(lint: &[&str], tests: Tests, threads: u32) -> (Sample, Running, Running) {
    let sample = project(lint, tests, threads);
    let root = sample.dir.path();
    let mut run = piped(
        sample
            .kept_command()
            .arg("run")
            .envs(fixture::tool_homes())
            .envs([
                ("FG_TEST_COLD_MEMORY_MIB", "2048"),
                ("FG_TEST_THREAD_MEMORY_MIB", "2048"),
            ]),
    );
    until_beside(&mut run, "all lint checks", || {
        lint.iter()
            .all(|n| root.join(format!("l{n}-started")).exists())
    });
    let mut peer = hold_threads(&sample, &(threads - 1).to_string(), "waiter");
    sample.write("finish-others", "");
    until_beside_all(
        &mut [&mut *run, &mut *peer],
        "lint gives the peer its threads",
        || root.join("waiter-up").exists(),
    );
    (sample, run, peer)
}

fn charges(sample: &Sample) -> Vec<u64> {
    let queue = queue_doc(sample);
    let mut widths: Vec<_> = queue["queue"]["running"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["threads"].as_u64().unwrap())
        .collect();
    widths.sort_unstable();
    widths
}

fn finish(sample: &Sample, run: Running) {
    sample.write("finish-tests", "");
    sample.write("go", "");
    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", crate::common::stdout(&out));
}

fn end_peer(sample: &Sample, peer: Running) {
    sample.write("waiter-done", "");
    assert!(peer.wait_with_output().unwrap().status.success());
}

#[test]
fn the_next_stage_recovers_the_threads_lint_gave_back_after_its_peer_ends() {
    recovers(Tests::Commands(&NAMES));
}

#[test]
fn one_rust_suite_recovers_the_threads_lint_gave_back_after_its_peer_ends() {
    recovers(Tests::Rust);
}

fn recovers(tests: Tests) {
    if guard_off() {
        return;
    }
    let (sample, mut run, peer) = after_lint(tests);
    let root = sample.dir.path();
    sample.write("finish-lint", "");
    until_beside(&mut run, "the tests start narrow", || {
        started_count(root) > 0
    });
    assert_eq!(started_count(root), 1);
    end_peer(&sample, peer);
    until_beside(&mut run, "all four tests start after the peer ends", || {
        started_count(root) == 4
    });
    let charged = charges(&sample);
    finish(&sample, run);
    assert_eq!(charged, [4]);
}

#[test]
fn one_fixed_check_claims_the_free_threads_before_its_launch() {
    if guard_off() {
        return;
    }
    let (sample, mut run, peer) = after_lint(Tests::Fixed);
    end_peer(&sample, peer);
    sample.write("finish-lint", "");
    let file = sample.dir.path().join("a-started");
    until_beside(&mut run, "the fixed check starts", || file.exists());
    let charged = charges(&sample);
    let width = std::fs::read_to_string(file).unwrap();
    finish(&sample, run);
    assert_eq!(width.trim(), "4");
    assert_eq!(charged, [4]);
}

#[test]
fn one_fixed_check_starts_on_what_is_free_while_the_peer_still_runs() {
    if guard_off() {
        return;
    }
    let (sample, mut run, peer) = after_lint(Tests::Fixed);
    sample.write("finish-lint", "");
    let file = sample.dir.path().join("a-started");
    until_beside(&mut run, "the fixed check starts without waiting", || {
        file.exists()
    });
    let width = std::fs::read_to_string(file).unwrap();
    end_peer(&sample, peer);
    finish(&sample, run);
    assert_eq!(width.trim(), "1");
}

#[test]
fn one_lint_check_gives_back_five_threads_and_tests_reclaim_them_when_the_peer_is_gone() {
    if guard_off() {
        return;
    }
    const SIX: &[&str] = &["a", "b", "c", "d", "e", "f"];
    let (sample, mut run, peer) = with_peer(&["a"], Tests::Commands(SIX), 6);
    let root = sample.dir.path();
    assert_eq!(
        std::fs::read_to_string(root.join("la-started"))
            .unwrap()
            .trim(),
        "6"
    );
    assert_eq!(charges(&sample), [1, 5]);
    end_peer(&sample, peer);
    sample.write("finish-lint", "");
    until_beside(&mut run, "six tests start after the peer ends", || {
        SIX.iter()
            .all(|name| root.join(format!("{name}-started")).exists())
    });
    let charged = charges(&sample);
    finish(&sample, run);
    assert_eq!(charged, [6]);
}

#[test]
fn a_second_fixed_check_can_give_back_the_threads_it_just_reclaimed() {
    if guard_off() {
        return;
    }
    let (sample, mut run, first) = with_peer(&["a"], Tests::Fixed, 6);
    let root = sample.dir.path();
    assert_eq!(charges(&sample), [1, 5]);
    end_peer(&sample, first);
    sample.write("finish-lint", "");
    until_beside(&mut run, "the next fixed check starts", || {
        root.join("a-started").exists()
    });
    assert_eq!(charges(&sample), [6]);
    let mut second = hold_threads(&sample, "5", "waiter-next");
    until_beside_all(
        &mut [&mut *run, &mut *second],
        "the second peer starts while the fixed check is still running",
        || root.join("waiter-next-up").exists(),
    );
    assert_eq!(charges(&sample), [1, 5]);
    sample.write("waiter-next-done", "");
    assert!(second.wait_with_output().unwrap().status.success());
    finish(&sample, run);
}
