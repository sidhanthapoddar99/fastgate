use super::{CONFIG, code, fifo, fixture, gate, git, guard_off, statuses, with_test_command};
use crate::common::{interrupt, stderr, stdout};
use std::fs;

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
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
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
    crate::common::write_project(
        root.join("fastgate.toml"),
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
            ["could-not-run", "could-not-run", "passed", "passed"]
        );
    }
}

#[test]
fn one_gib_share_allows_another_worktree_to_finish_while_the_gate_holds_its_grant() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let peer = fixture();
    let root = sample.dir.path();
    // Both checkouts share a queue. Give their gates a one-thread cap so the
    // barrier measures the 1 GiB share with CPU room available for the peer.
    let global = sample.home.path().join("fastgate/fastgate.toml");
    fs::write(global, crate::queue::GLOBAL.replace("99%", "0%")).unwrap();
    let config = with_test_command("touch .git/gate.ready; cat .git/gate.release");
    crate::common::write_project(
        root.join("fastgate.toml"),
        config.replace("cpu = \"2\"", "cpu = \"1\""),
    )
    .unwrap();
    peer.write(
        "fastgate.toml",
        &crate::common::bounded(CONFIG.replace("cpu = \"2\"", "cpu = \"1\"")),
    );
    fifo(&root.join(".git/gate.release"));
    let mut command = sample.command();
    command.args(["gate", "--all", "--json"]);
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
            let peer_output = (!alone).then(|| {
                sample
                    .command()
                    .current_dir(peer.dir.path())
                    .args(["gate", "--all", "--json"])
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
    let root = sample.dir.path();
    let config = CONFIG.replace("[target.app-tests]", "[target.app-tests]\nthreads = 1");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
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
    let config =
        with_test_command(r#"printf '\n[step.new]\ncommand = [\"true\"]\n' >> fastgate.toml"#);
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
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
    let config = with_test_command("cat .git/together").replace(
        "[target.app-tests]",
        "[target.app-tests]\nthreads = 1\ntimeout = '60s'",
    );
    let config = format!(
        "{config}\n[target.peer-tests]\nthreads = 1\ntimeout = '60s'\nrunner = 'command'\ncommand = ['/bin/sh', '-c', 'printf x > .git/together']\n"
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(
        doc["rungs"][2]["details"]["targets"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
