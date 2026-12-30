use super::{APP, PASSES, app_with, code, fifo, fixture, gate, git, guard_off, statuses};
use crate::common::{interrupt, stderr, stdout};
use std::fs;

#[test]
fn a_clean_project_with_only_native_checks_reports_no_test_work() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let app = app_with(PASSES);
    let (native, _) = app.split_once("custom:").unwrap();
    sample.write(APP, native);
    git(root, &["commit", "-qam", "keep native checks only"]);
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
    assert_eq!(doc["rungs"][2]["details"]["no_work"], "no_tests");
}

#[test]
fn a_linter_that_runs_only_when_asked_cannot_make_a_broken_edit_green() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let own = "language: python\npaths: [app/lint.py]\nroot: app\ntypecheck: false\n\
               custom:\n  style: { type: lint, run: ['false'], when: asked }\n";
    let tests = app_with(PASSES) + "typecheck: false\n";
    sample.config(&[
        ("boundaries/app.yaml", &tests),
        ("boundaries/scripts.yaml", own),
    ]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "run the lint only when asked"]);
    fs::write(root.join("app/lint.py"), "value = 'bad'\n").unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(statuses(&doc)[0], "could-not-run", "{doc:#}");
}

#[test]
fn a_gate_with_limits_of_its_own_lets_another_worktree_finish_beside_it() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let peer = fixture();
    let root = sample.dir.path();
    // One queue serves both checkouts, and its machine has room for two such gates.
    let limits = ["--max-threads", "1", "--max-memory", "1GiB"];
    let waits = app_with("touch .git/gate.ready; cat .git/gate.release");
    sample.write(APP, &waits);
    sample.machine("cpu=2 memory=2GiB");
    fifo(&root.join(".git/gate.release"));
    let mut command = sample.command();
    command.args(["gate", "--all", "--json"]).args(limits);
    let mut observed = None;
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut command,
        &root.join(".git/gate.ready"),
        |_| {
            let store = interrupt::active_store(&sample.runtime().join("fastgate/queue"));
            let scan = store.scan().unwrap();
            let grant = scan
                .leases
                .iter()
                .find(|live| live.lease.ticket.parent.is_none())
                .unwrap();
            let alone = grant.lease.ticket.ask.alone;
            let peer_output = (!alone).then(|| {
                sample
                    .command()
                    .current_dir(peer.dir.path())
                    .args(["gate", "--all", "--json"])
                    .args(limits)
                    .output()
            });
            observed = Some((alone, peer_output));
        },
    );
    assert_eq!(code(&out), 130, "{}\n{}", stdout(&out), stderr(&out));
    let (alone, peer_output) = observed.expect("the first gate reached its barrier");
    assert!(!alone, "the first gate asked for an exclusive grant");
    let peer = peer_output.expect("the peer ran").expect("start the peer");
    assert_eq!(code(&peer), 0, "{}\n{}", stdout(&peer), stderr(&peer));
    let report = serde_json::from_slice(&peer.stdout).expect("peer gate receipt");
    assert_eq!(statuses(&report), ["passed"; 4], "{report}");
}

#[test]
fn native_checks_can_use_more_threads_than_the_explicit_test_leaf() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    sample.write(APP, &(app_with(PASSES) + "    parallel: false\n"));
    let report = gate(&sample, &["--all"], 0);
    assert_eq!(report["rungs"][0]["details"]["threads"], 2, "{report}");
    assert_eq!(report["rungs"][1]["details"]["threads"], 2, "{report}");
    assert_eq!(report["rungs"][2]["details"]["width"], 1, "{report}");
}

#[test]
fn the_check_rung_refuses_config_changed_by_a_test() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let edits = r"printf 'checks: { limit: 5m }\n' >> .fastgate/fastgate.yaml";
    sample.write(APP, &app_with(edits));
    let report = gate(&sample, &["--all"], 3);
    assert_eq!(statuses(&report), ["passed", "passed", "passed", "not-run"]);
    let said = report["diagnostics"].to_string();
    assert!(said.contains("the gate config changed"), "{report:#}");
}

#[test]
fn two_tests_can_share_gate_memory_while_they_wait_for_each_other() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fifo(&root.join(".git/together"));
    let alone = "    parallel: false\n    limit: 60s\n";
    let peer = "  peer:\n    type: test\n    run: [/bin/sh, -c, printf x > .git/together]\n";
    let tests = app_with("cat .git/together") + alone + peer + alone;
    sample.write(APP, &tests);
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(
        doc["rungs"][2]["details"]["targets"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
