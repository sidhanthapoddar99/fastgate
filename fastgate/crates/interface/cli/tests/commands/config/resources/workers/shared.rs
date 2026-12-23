//! A run keeps a service until its final consumer retires.
use super::*;

fn service(check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let recipe = format!(
        r#"inputs: [boot.sh, retire.sh]
share: run
start:
  - run: [sh, boot.sh]
    env:
      STATE: '{}'
stop:
  - run: [sh, retire.sh]
    env:
      STATE: '{}'
"#,
        root.display(),
        root.display()
    );
    with_fixture(&recipe, |p, _, env| {
        fs::write(
            p.dir.path().join("boot.sh"),
            r#"set -eu
echo "$FASTGATE_ID" >> "$STATE/starts"
echo "$FASTGATE_ID" > "$FASTGATE_DIR/id"
printf "SHARED_DIR=%s\n" "$FASTGATE_DIR" > "$FASTGATE_ENV"
"#,
        )
        .unwrap();
        fs::write(
            p.dir.path().join("client.sh"),
            format!(
                "set -eu\ncat \"$SHARED_DIR/id\" >> '{}/uses'\n",
                root.display()
            ),
        )
        .unwrap();
        fs::write(
            p.dir.path().join("retire.sh"),
            r#"set -eu
test -f "$FASTGATE_DIR/id" || exit 0
test "$(cat "$FASTGATE_DIR/id")" = "$FASTGATE_ID"
test ! -e "$STATE/blocked"
echo "$FASTGATE_ID" >> "$STATE/stops"
rm "$FASTGATE_DIR/id"
"#,
        )
        .unwrap();
        common::commit(p.dir.path(), "one owner and two clients");
        check(p, root, env)
    });
}

const BOTH: &[&str] = &["run", "a", "b", "--json"];

#[test]
fn one_service_per_run_and_reuse_only_after_the_last_stop() {
    service(|p, root, env| {
        let (doc, out) = p.json(BOTH, env);
        assert!(out.status.success(), "{doc}");
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("uses")).unwrap(),
            starts.repeat(2)
        );
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), starts);
        common::assert_reused(&p.json(BOTH, env).0, &["a", "b"]);
        assert_eq!(fs::read_to_string(root.join("starts")).unwrap(), starts);
        assert!(
            p.run(&["run", "a", "b", "--no-cache"], env)
                .status
                .success()
        );
        let after = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(after.lines().count(), 2);
        assert_ne!(after.lines().next(), after.lines().last());
    });
}

#[test]
fn a_failed_shared_stop_withholds_every_dependent_pass() {
    failed_stop(BOTH);
}
#[test]
fn serial_stop_failure_keeps_both_passes_private() {
    failed_stop(&["run", "a", "b", "--json", "--write-cap", "1073741824"]);
}
fn failed_stop(first: &[&str]) {
    service(|p, root, env| {
        fs::write(root.join("blocked"), "").unwrap();
        let (doc, out) = p.json(first, env);
        assert_eq!(out.status.code(), Some(3), "{doc}");
        assert_eq!(doc["targets"].as_array().map(Vec::len), Some(2), "{doc}");
        assert_eq!(
            fs::read_to_string(root.join("uses"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        fs::remove_file(root.join("blocked")).unwrap();
        assert!(p.run(&["resources", "gc"], env).status.success());
        let (doc, out) = p.json(BOTH, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(
            fs::read_to_string(root.join("uses"))
                .unwrap()
                .lines()
                .count(),
            4
        );
    });
}

#[test]
fn startup_cannot_hand_out_a_generation_after_an_input_edit() {
    changed(BOTH);
}
#[test]
fn single_client_cannot_use_changed_inputs() {
    changed(&["run", "a", "--json"]);
}
fn changed(args: &[&str]) {
    let recipe = r#"inputs: [catalog]
share: run
start:
  - run: [sh, -c, 'echo changed > catalog && touch "$FASTGATE_DIR/data" && printf "PRIVATE_FILE=%s/data\nPRIVATE_TOKEN=token\n" "$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
"#;
    with_fixture(recipe, |p, log, env| {
        fs::write(p.dir.path().join("catalog"), "original").unwrap();
        common::commit(p.dir.path(), "catalog");
        let (doc, out) = p.json(args, env);
        assert!(!out.status.success() && !log.exists(), "{doc}");
        assert!(doc.to_string().contains("generation changed"), "{doc}");
    });
}

#[test]
fn a_failed_private_start_releases_only_its_shared_claim() {
    service(|p, root, env| {
        let boundary = p.dir.path().join(".fastgate/boundaries/api.toml");
        let targets = fs::read_to_string(&boundary)
            .unwrap()
            .replace("[target.a]", "[target.a]\nresources=['web','broken']");
        fs::write(boundary, targets).unwrap();
        fs::write(
            p.dir.path().join(".fastgate/resources/broken.yaml"),
            "inputs: []\nstart:\n  - run: ['false']\nstop: []\n",
        )
        .unwrap();
        common::commit(p.dir.path(), "private failure");
        let (doc, out) = p.json(&["run", "a", "b", "--no-fail-fast", "--json"], env);
        assert!(!out.status.success(), "{doc}");
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("uses")).unwrap_or_default(),
            starts,
            "{doc}"
        );
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), starts);
    });
}

/// The fixed machine has threads for both targets, but not the memory of both private servers.
#[test]
fn a_target_that_waited_for_memory_says_so() {
    service(|p, _, env| {
        let boundary = p.dir.path().join(".fastgate/boundaries/api.toml");
        let targets = fs::read_to_string(&boundary).unwrap();
        fs::write(boundary, targets.replace("['web']", "['web','large']")).unwrap();
        common::write(
            p.dir.path(),
            ".fastgate/resources/large.yaml",
            "inputs: []\nmemory: 70GiB\nstart:\n  - run: ['true']\nstop: []\n",
        );
        common::commit(p.dir.path(), "a large private server");
        let (doc, out) = p.json(BOTH, &[env, &[common::FIXED_QUEUE]].concat());
        assert!(out.status.success(), "{doc}");
        let targets = doc["targets"].as_array().unwrap().iter();
        let mut reasons: Vec<_> = targets
            .map(|t| t["in_run_queue_reason"].as_str().unwrap())
            .collect();
        reasons.sort_unstable();
        assert_eq!(reasons, ["memory", "setup"], "{doc}");
    });
}

#[test]
fn a_lost_service_drains_running_clients_and_cannot_earn_a_pass() {
    with_fixture(&format!("share: run\n{SERVER}"), |p, log, env| {
        fs::write(
            p.dir.path().join("client.sh"),
            r#"set -eu
echo "$SERVICE_PID" >> "$LOG"
kill -TERM "$SERVICE_PID" || :
"#,
        )
        .unwrap();
        common::commit(p.dir.path(), "service exits under clients");
        for _ in 0..2 {
            let (doc, out) = p.json(BOTH, env);
            assert!(!out.status.success() && log.exists(), "{doc}");
            let pids = fs::read_to_string(log).unwrap();
            assert!(
                pids.lines()
                    .all(|pid| !Path::new("/proc").join(pid).exists())
            );
            fs::remove_file(log).unwrap();
        }
    });
}

#[test]
fn a_serial_run_keeps_one_service_for_both_clients() {
    service(|p, root, env| {
        let (doc, out) = p.json(
            &["run", "a", "b", "--write-cap", "1073741824", "--json"],
            env,
        );
        assert!(out.status.success(), "{doc}");
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("uses")).unwrap(),
            starts.repeat(2)
        );
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), starts);
    });
}

#[test]
fn a_short_waiter_expires_without_stopping_a_long_waiter() {
    service(|p, root, env| {
        let boundary = p.dir.path().join(".fastgate/boundaries/api.toml");
        let targets = fs::read_to_string(&boundary)
            .unwrap()
            .replace("[target.a]", "[target.a]\ntimeout='1s'");
        fs::write(boundary, targets).unwrap();
        let script = p.dir.path().join("boot.sh");
        let mut body = fs::read_to_string(&script).unwrap();
        body.push_str("python3 -c 'import threading; threading.Event().wait(2)'\n");
        fs::write(script, body).unwrap();
        common::commit(p.dir.path(), "one short waiter");
        let (doc, out) = p.json(&["run", "a", "b", "--no-fail-fast", "--json"], env);
        assert!(!out.status.success(), "{doc}");
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("uses")).unwrap_or_default(),
            starts,
            "{doc}"
        );
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), starts);
    });
}

mod admission;

mod retirement;

#[test]
fn clean_retirement_after_private_setup_failure_allows_the_next_serial_file() {
    serial_private_failure(false);
}

#[test]
fn a_proved_early_server_exit_allows_the_next_serial_file() {
    serial_private_failure(true);
}

fn serial_private_failure(server: bool) {
    service(|p, root, env| {
        let dir = p.dir.path();
        common::write(
            dir,
            ".fastgate/boundaries/api.toml",
            r#"paths=['cases/**']
resources=['web','copy']
[target.a]
runner='command'
per-file={files=['cases/a.txt'],command=['sh','client.sh','{file}']}
[target.b]
runner='command'
per-file={files=['cases/b.txt'],command=['sh','client.sh','{file}']}
"#,
        );
        common::write(
            dir,
            ".fastgate/resources/copy.yaml",
            r#"inputs: []
start:
  - run: ['true']
ready:
  - run: [sh, -c, 'if test "$FASTGATE_CASE" = cases/a.txt; then echo "private ready failed"; exit 1; fi']
stop:
  - run: ['true']
"#,
        );
        for name in ["a", "b"] {
            common::write(dir, &format!("cases/{name}.txt"), name);
        }
        if server {
            common::write(
                dir,
                ".fastgate/resources/copy.yaml",
                r#"inputs: []
start:
  - run: [mkfifo, "{dir}/ready"]
  - run: [sh, -c, 'read go < "$FASTGATE_DIR/ready"; if test "$FASTGATE_CASE" = cases/a.txt; then echo "private ready failed"; exit 1; fi; exec python3 -c "import signal;signal.pause()"']
    background: true
ready:
  - run: [sh, -c, 'echo x > "$FASTGATE_DIR/ready"; if test "$FASTGATE_CASE" = cases/a.txt; then exec python3 -c "import signal;signal.pause()"; fi']
stop: []
"#,
            );
        }
        common::commit(dir, "serial failure with a clean stop");
        let (doc, out) = p.json(
            &[
                "run",
                "a",
                "b",
                "--no-fail-fast",
                "--write-cap",
                "1073741824",
                "--json",
            ],
            env,
        );
        assert!(
            !out.status.success() && doc.to_string().contains("private ready failed"),
            "{doc}"
        );
        let started = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("uses")).ok(),
            Some(started.clone()),
            "{doc}"
        );
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), started);
    });
}
