use super::{CONFIG, Sample, code, fixture, gate, git, guard_off, statuses};
use crate::common::{LIGHT_JOBS, interrupt};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn prime(sample: &Sample, args: &[&str]) -> Value {
    let (doc, out) = sample.json_env(args, &[LIGHT_JOBS, ("FASTGATE_CACHE_SAMPLE_BPS", "0")]);
    assert_eq!(code(&out), 0, "{doc}");
    doc
}

fn assert_hit(report: &Value) {
    assert_eq!(report["cache"][0]["decision"], "hit", "{report}");
}

#[test]
fn standalone_run_and_gate_share_a_declared_pass_both_ways() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    prime(&sample, &["run", "app-tests"]);
    assert_hit(&gate(&sample, &["--all"], 0)["rungs"][2]["details"]);

    let sample = fixture();
    gate(&sample, &["--all"], 0);
    assert_hit(&prime(&sample, &["run", "app-tests"]));
}

#[test]
fn standalone_typecheck_and_gate_share_a_pass_across_different_grants() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let types = prime(&sample, &["typecheck", "--changed", "HEAD~1"]);
    let ladder = gate(&sample, &["--all"], 0);
    let after = &ladder["rungs"][1]["details"];
    assert_ne!(types["memory_bytes"], after["memory_bytes"]);
    assert_hit(after);

    let sample = fixture();
    gate(&sample, &["--all"], 0);
    assert_hit(&prime(&sample, &["typecheck", "--changed", "HEAD~1"]));
}

#[test]
fn a_clean_project_without_automatic_tests_cannot_report_green() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let (share, rest) = CONFIG.split_once("[target.app-tests]").unwrap();
    let (_, native) = rest.split_once("[target.app-lint]").unwrap();
    let config = format!("{share}[target.app-lint]{native}")
        .replace("follows = [\"app-tests\"]", "reads = [\"app/**\"]");
    let root = sample.dir.path();
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "keep native checks only"]);
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(
        statuses(&doc),
        ["no-work", "no-work", "could-not-run", "passed"]
    );
}

#[test]
fn an_opt_in_only_linter_cannot_make_a_broken_edit_green() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("fast-gate.toml"),
        CONFIG.replace(
            "[target.app-lint]",
            "[target.app-lint]\nselection = 'opt-in'",
        ),
    )
    .unwrap();
    git(root, &["commit", "-qam", "make lint opt-in"]);
    fs::write(root.join("app/lint.py"), "value = 'bad'\n").unwrap();
    for args in [&["--changed"][..], &["--delta", "HEAD"][..]] {
        let doc = gate(&sample, args, 3);
        assert_eq!(
            statuses(&doc),
            ["could-not-run", "passed", "passed", "passed"]
        );
    }
}

fn fifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

fn with_test_command(command: &str) -> String {
    CONFIG.replace("test \\\"$(cat verdict.txt)\\\" = pass", command)
}

#[test]
fn one_gib_share_allows_another_worktree_to_finish_while_the_gate_holds_its_grant() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let peer = fixture();
    let root = sample.dir.path();
    let config = with_test_command("touch .git/gate.ready; cat .git/gate.release");
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    fifo(&root.join(".git/gate.release"));
    let mut command = sample.command();
    command.args(["gate", "--all", "--rerun", "--json"]);
    let mut observed = None;
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut command,
        &root.join(".git/gate.ready"),
        || {
            let store = interrupt::active_store(&sample.runtime().join("fastgate/queue"));
            let scan = store.scan().unwrap();
            let grant = scan
                .leases
                .iter()
                .find(|live| live.lease.ticket.parent.is_none())
                .unwrap();
            let alone = grant.lease.ticket.ask.alone;
            let peer_exit = (!alone).then(|| {
                let mut other = sample.command();
                let output = other
                    .current_dir(peer.dir.path())
                    .args(["gate", "--all", "--rerun", "--json"])
                    .output()
                    .unwrap();
                code(&output)
            });
            observed = Some((alone, peer_exit));
        },
    );
    assert_eq!(code(&out), 130);
    assert_eq!(observed, Some((false, Some(0))));
}

#[test]
fn native_checks_can_use_more_threads_than_the_explicit_test_leaf() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = CONFIG.replace("[target.app-tests]", "[target.app-tests]\nthreads = 1");
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    let report = gate(&sample, &["--all", "--rerun"], 0);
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
    let config =
        with_test_command(r#"printf '\n[step.new]\ncommand = [\"true\"]\n' >> fast-gate.toml"#);
    fs::write(sample.dir.path().join("fast-gate.toml"), config).unwrap();
    let report = gate(&sample, &["--all", "--rerun"], 3);
    assert_eq!(
        statuses(&report),
        ["passed", "passed", "passed", "could-not-run"]
    );
}

#[test]
fn two_tests_can_share_gate_memory_while_they_wait_for_each_other() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fifo(&root.join(".git/together"));
    let config = with_test_command("cat .git/together").replace(
        "[target.app-tests]",
        "[target.app-tests]\nthreads = 1\ntimeout = '5s'",
    );
    let config = format!(
        "{config}\n[target.peer-tests]\nthreads = 1\ntimeout = '5s'\nrunner = 'command'\ncommand = ['/bin/sh', '-c', 'printf x > .git/together']\n"
    );
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    let doc = gate(&sample, &["--all", "--rerun"], 0);
    assert_eq!(
        doc["rungs"][2]["details"]["targets"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
