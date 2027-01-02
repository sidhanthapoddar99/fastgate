//! A check that used a service can finish before the rest of its run stops.

use super::{COLD, TAKES, read, said};
use crate::common::kinds::kind;
use crate::common::{
    Sample, assert_reused,
    busy::{piped, until_beside},
    commit, document, guard_off,
    interrupt::interrupt_when,
};

mod shares;

const SERVICE: &str = "\
services:
  server:
    run: ['true']
    ready: ['true']
    refresh:
      run: ['true']
      cleanup: [sh, drop.sh]
    cleanup: ['true']
    reads: []
";

/// The short check returns its copy while the longer one still borrows the server.
fn project(work: &str) -> Sample {
    let api = "\
paths: ['**']
custom:
  early: { type: test, run: [sh, early.sh], reads: [], resources: [db] }
  work: { type: test, run: [python3, takes.py], reads: [], limit: 60s, resources: [db] }
";
    let ignored = "/early\n/tried\n/held\n";
    let sample = Sample::with_config(&[
        ("boundaries/api.yaml", api),
        ("resources/db.yaml", SERVICE),
        (".fastignore", ignored),
    ]);
    sample.machine("cpu=2 memory=4096MiB");
    crate::common::write(
        &sample.home.path().join("fastgate"),
        "fastgate.yaml",
        "resources: { container-memory: 64MiB }\n",
    );
    sample.write(".gitignore", ignored);
    sample.write("drop.sh", "true\n");
    sample.write("early.sh", "echo yes >> early\n");
    sample.write("takes.py", work);
    sample.write("asked", "950");
    commit(sample.dir.path(), "a service and a later check");
    sample
}

/// A live progress event can precede the verification of the check's inputs.
/// Wait for the actual handoff before stopping the gate.
fn handed_off(sample: &Sample) -> bool {
    let logs = std::fs::read_dir(sample.home.path().join("fastgate/logs"));
    let folders = logs.into_iter().flatten().flatten();
    let notes = folders.filter_map(|e| std::fs::read_dir(e.path().join("open-ends")).ok());
    if !sample.dir.path().join("tried").exists() {
        return false;
    }
    notes
        .flatten()
        .flatten()
        .any(|note| note.file_name().to_string_lossy().starts_with("borrowed."))
}

fn why(sample: &Sample) -> String {
    let out = sample
        .kept_command()
        .args(["why", "api.early"])
        .output()
        .unwrap();
    crate::common::stdout(&out)
}

fn beside(sample: &Sample) -> (serde_json::Value, i32) {
    beside_with(sample, &mut sample.kept_command())
}

fn beside_with(sample: &Sample, cmd: &mut std::process::Command) -> (serde_json::Value, i32) {
    sample.write("held", "");
    let mut gate = piped(cmd.args(["run", "--json"]).envs([COLD]));
    until_beside(
        &mut gate,
        "one borrower passed and the other is running",
        || handed_off(sample),
    );
    std::fs::remove_file(sample.dir.path().join("held")).unwrap();
    let output = gate.wait_with_output().unwrap();
    document(&output)
}

fn reused(sample: &Sample) {
    let mut command = sample.kept_command();
    let out = command
        .args(["run", "api.early", "--json"])
        .envs([COLD])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(read(sample, "early"), "yes\n", "{doc}");
    assert_reused(&doc, &["api.early"]);
}

#[test]
fn a_finished_borrower_survives_a_later_memory_stop() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    let (doc, exit) = beside(&sample);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
    reused(&sample);
}

#[test]
fn a_finished_borrower_survives_a_later_interrupt() {
    let sample = project("import time\nopen('tried', 'w').close()\ntime.sleep(300)\n");
    let mut cmd = sample.kept_command();
    let out = interrupt_when(
        cmd.args(["run", "api.early", "api.work", "--json"])
            .envs([COLD]),
        || handed_off(&sample) && why(&sample).contains("shared service"),
    );
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    assert_eq!(read(&sample, "early"), "yes\n");
    let why = why(&sample);
    assert!(
        why.contains("stopped before the pass could be stored"),
        "{why}"
    );
    reused(&sample);
}

#[test]
fn a_finished_borrower_survives_a_later_failure() {
    let sample = project(&TAKES.replace("PARTS = 32", "raise SystemExit(1)"));
    let (doc, exit) = beside(&sample);
    assert_eq!(exit, 1, "{doc}");
    reused(&sample);
}

#[test]
fn a_warm_service_says_how_long_it_stays_available() {
    let sample = project("pass\n");
    let mut run = sample.kept_command();
    let out = run
        .args(["run", "api.early", "--json"])
        .envs([COLD])
        .output()
        .unwrap();
    assert_eq!(document(&out).1, 0);
    let out = sample
        .kept_command()
        .args(["resources", "status"])
        .output()
        .unwrap();
    let status = crate::common::stdout(&out);
    assert!(
        status.contains("db.server") && status.contains("30 min") && !status.contains("pending"),
        "{status}"
    );
}

fn database() -> Sample {
    use super::super::services_live::{fetch_image, template};
    fetch_image();
    let sample = project(TAKES);
    let file = ".fastgate/boundaries/api.yaml";
    sample.write(
        file,
        &read(&sample, file).replace(
            "resources: [db]",
            "resources: [db], container-images: ['postgres:19.0']",
        ),
    );
    let service = template("resources/database.yaml").replace(
        "export: [DATABASE_URL, ADMIN_URL]",
        "export: [DATABASE_URL, ADMIN_URL, DB_NAME]",
    );
    sample.write(
        ".fastgate/fastgate.yaml",
        "checks: { variables: { keep: [DOCKER_HOST] } }\n",
    );
    sample.write(".fastgate/resources/db.yaml", &service);
    sample.write(".fastgate/scripts/pg.sh", &template("scripts/pg.sh"));
    sample.write(
        "migrations/1_orders.sql",
        "CREATE TABLE orders (id int);\nINSERT INTO orders VALUES (1);\n",
    );
    sample.write(
        "query.sh",
        r#"set -eu
copy=${DATABASE_URL##*/}
test "$(docker exec "$DB_NAME" psql -XAtq -U pgsh "$copy" -c 'select count(*) from orders')" = 1
echo "$DB_NAME" >> ".git/$1"
"#,
    );
    sample.write("early.sh", "sh query.sh early\n");
    sample.write(
        "takes.py",
        &format!("import subprocess\nsubprocess.check_call(['sh','query.sh','work'])\n{TAKES}"),
    );
    crate::common::write(
        &sample.home.path().join("fastgate"),
        "fastgate.yaml",
        "resources: { container-memory: 512MiB }\n",
    );
    commit(sample.dir.path(), "two checks of one database");
    sample
}

#[test]
fn a_database_check_passes_once_across_a_memory_retry() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    check_database(&database());
}

fn check_database(sample: &Sample) {
    let host = super::super::services_live::docker_host();
    let command = || {
        let mut cmd = sample.kept_command();
        cmd.env("DOCKER_HOST", &host);
        cmd
    };
    let (doc, exit) = beside_with(sample, &mut command());
    let cleanup = command().args(["resources", "gc"]).output().unwrap();
    assert!(cleanup.status.success(), "{cleanup:?}");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    let early = read(sample, ".git/early");
    let work = read(sample, ".git/work");
    crate::common::assert_reused(&kind(&doc, "tests"), &["api.early"]);
    assert_eq!(early.lines().count(), 1, "{doc}");
    assert_eq!(work, early.repeat(2), "{doc}");
}

/// A successful cleanup can still say that the server lost a process.
#[test]
fn a_kill_reported_while_recovering_a_copy_invalidates_the_finished_borrower() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    sample.write(
        "drop.sh",
        "if mkdir .git/once 2>/dev/null; then echo 'the server was killed for memory'; fi\n",
    );
    commit(sample.dir.path(), "the copy reports a memory kill");
    let (doc, exit) = beside(&sample);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_eq!(read(&sample, "early"), "yes\nyes\n", "{doc}");
}

/// A service can already have ended when a different check exhausts the grant.
#[test]
fn a_returned_service_does_not_wait_for_an_unrelated_check() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    let file = ".fastgate/boundaries/api.yaml";
    sample.write(
        file,
        &read(&sample, file).replace("limit: 60s, resources: [db]", "limit: 60s"),
    );
    commit(sample.dir.path(), "only the short check needs a service");
    let (doc, exit) = beside(&sample);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
}

#[test]
fn a_stuck_copy_after_a_memory_stop_only_keeps_the_service() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    sample.write(
        "drop.sh",
        &format!(
            "if ! test -f '{}/.git/allow'; then echo 'copy still in use' >&2; exit 9; fi\n",
            sample.dir.path().display()
        ),
    );
    commit(sample.dir.path(), "copy cleanup fails until allowed");
    let run = |args: &[&str]| {
        sample
            .kept_command()
            .args(args)
            .envs([COLD])
            .output()
            .unwrap()
    };
    let (doc, exit) = document(&run(&["run", "api.work", "--json"]));
    assert_eq!(exit, 3, "{doc}");
    assert_service_stop(&doc);
    let owner = doc["admission"]["run_id"].as_str().unwrap();
    for action in ["why", "cancel"] {
        let out = run(&["queue", action, owner]);
        let text = format!(
            "{}{}",
            crate::common::stdout(&out),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("fastgate resources gc"), "{text}");
    }
    assert_room_for_waiter(&run);
    sample.write(".git/allow", "yes");
    let (gc, exit) = document(&run(&["resources", "gc", "--json"]));
    assert_eq!(exit, 0, "{gc}");
    let (queue, exit) = document(&run(&["queue", "--json"]));
    assert_eq!(exit, 0, "{queue}");
    assert_eq!(queue["queue"]["running"], serde_json::json!([]), "{queue}");
}

fn assert_service_stop(doc: &serde_json::Value) {
    let stop = said(doc, "FG8024");
    let cause = &stop[0].0;
    assert!(
        cause.contains(
            "Run limit 256.0 MiB, grant 320.0 MiB, including 64.0 MiB for services (db.server)"
        ),
        "{cause}"
    );
    assert!(!cause.contains("queue exec"), "{cause}");
    assert!(
        doc.to_string().contains("resource stop failed (exit 9)"),
        "{doc}"
    );
    assert!(
        !doc.to_string().contains("copy still in use"),
        "withheld output: {doc}"
    );
    assert!(said(doc, "FG8040").is_empty(), "{doc}");
    for key in ["runner_memory_bytes", "service_memory_bytes"] {
        assert_eq!(
            doc["widths"]["entries"][0][key], doc["admission"][key],
            "{doc}"
        );
    }
}

fn assert_room_for_waiter(run: &impl Fn(&[&str]) -> std::process::Output) {
    let (waiting, exit) = document(&run(&[
        "queue",
        "exec",
        "--no-wait",
        "--edit",
        "--json",
        "--memory",
        "3904MiB",
        "--",
        "true",
    ]));
    assert_eq!(exit, 0, "{waiting}");
}
