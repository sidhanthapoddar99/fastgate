//! A real xdist controller must see exactly one independent server per worker.
use super::*;
use crate::common::{assert_json_exit, bounded, commit};

const CHECK: &str = r#"
import os
from urllib.parse import urlparse

def test_binding(worker_id):
    assert os.environ["PYTEST_XDIST_WORKER_COUNT"] == "2"
    assert worker_id in ("gw0", "gw1")
    assert not any(key.startswith("PG") for key in os.environ)
    urls = os.environ["WORKER_URLS"].split()
    ports = {urlparse(url).port for url in [os.environ["DATABASE_URL"], *urls]}
    assert len(urls) == 2 and len(ports) == 3
    assert all(urlparse(url).hostname == "127.0.0.1" for url in urls)
    print(urls)
    print("worker password =", urlparse(urls[0]).password)
"#;

#[test]
#[ignore = "requires FG_PYTEST_PYTHON with pytest and pytest-xdist and Docker"]
fn pytest_controller_releases_its_servers_even_after_a_failed_case() {
    let (sample, _fixture) = database_sample();
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    let config = format!(
        r#"
[target.py]
runner = "pytest"
executable = "{python}"
database = "d"
worker-urls-env = "WORKER_URLS"
parallel = true
split = false
cache-inputs = "never"
budget = "1m"
{}
"#,
        &DATABASE[DATABASE.find("[database.d]").unwrap()..]
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write("test_db.py", CHECK);
    sample.write("test_second.py", CHECK);
    commit(sample.dir.path(), "a worker pool");
    for exit in [0, 1] {
        check(&sample, exit);
        sample.write("test_db.py", &format!("{CHECK}\n    assert False\n"));
    }
}

/// The template's build runs beside pytest, so what it leaves is no fault of a test. A failed case
/// is told only once every pytest process has ended, and must still be told then.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON with pytest and pytest-xdist and Docker"]
fn a_failed_case_is_told_beside_a_process_that_a_template_build_left() {
    let (sample, _fixture) = database_sample();
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    let database = &DATABASE[DATABASE.find("[database.d]").unwrap()..];
    let leaves = "\"sleep 304 </dev/null >/dev/null 2>&1 &\"";
    let config = format!(
        "[target.py]\nrunner = \"pytest\"\nexecutable = \"{python}\"\ndatabase = \"d\"\n\
         worker-urls-env = \"WORKER_URLS\"\nparallel = true\nsplit = false\ncache-inputs = \"never\"\n\
         budget = \"1m\"\n{}",
        database.replace("\"true\"", leaves)
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write("test_db.py", &format!("{CHECK}\n    assert False\n"));
    sample.write("test_second.py", CHECK);
    commit(sample.dir.path(), "a build that leaves a process");
    let mut command = sample.kept_command();
    let out = command
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .env("FG_TEST_SHORT_RETIREMENT", "1")
        .env("DOCKER_HOST", docker_host())
        .args(["run", "py", "--json"])
        .output();
    let report = assert_json_exit(&out.unwrap(), 3);
    let row = &report["targets"][0];
    assert_eq!(row["cases"]["passed"], 1, "{report}");
    assert_eq!(row["cases"]["failed"], 1, "{report}");
    assert_eq!(report["failures"][0]["case"], "test_db.py test_binding");
    let sleep = crate::common::program("sleep");
    assert_eq!(row["left_running"]["program"], sleep, "{report}");
    assert_no_workers(&sample);
}

fn check(sample: &Sample, exit: i32) {
    let mut command = sample.kept_command();
    command.env("FG_TEST_COLD_MEMORY_MIB", "4096");
    let host = docker_host();
    let out = command
        .env("DOCKER_HOST", &host)
        .env("PGSERVICE", "dummy")
        .env("PGHOST", "invalid")
        .env("PGPASSFILE", "/dummy")
        .env("DATABASE_URL", "postgres://invalid")
        .args(["run", "py", "--json", "--no-fail-fast"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, exit);
    let raw = regex::Regex::new("(:[0-9a-f]{64}@|worker password = [0-9a-f]{64})").unwrap();
    assert!(!raw.is_match(&report.to_string()));
    let log = std::fs::read_to_string(report["targets"][0]["log"].as_str().unwrap()).unwrap();
    assert!(!raw.is_match(&log));
    assert_no_workers(sample);
}

/// The template is run by the supervised worker. Its starter, outside the worker
/// cgroup, must retire the entire private fleet when no hook in the worker can run.
#[test]
fn killed_pool_worker_returns_no_live_servers_to_the_queue() {
    let (sample, _fixture) = database_sample();
    configure_kill(&sample, false);
    let out = sample
        .kept_command()
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .env("DOCKER_HOST", docker_host())
        .args(["run", "py", "--json", "--no-fail-fast"])
        .output()
        .unwrap();
    assert!(
        sample.dir.path().join("killed").exists(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!out.status.success());
    assert_no_workers(&sample);
}

#[test]
fn standalone_gc_releases_the_private_servers_of_a_killed_starter() {
    use fastgate_queue::store::Liveness;
    let (sample, _fixture) = database_sample();
    configure_kill(&sample, true);
    let host = docker_host();
    let root = sample.dir.path();
    let mut command = sample.kept_command();
    command
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .env("DOCKER_HOST", &host)
        .args(["run", "py", "--json", "--no-fail-fast"]);
    let mut starter = Starter::spawn(&mut command, root);
    starter.wait_for(&root.join("ready"), "the private servers to start");
    leave_a_worker_database(&sample, &host);
    let queue = store(&sample);
    let run = queue.scan().unwrap().leases[0].lease.run().clone();
    let lease = queue.lease_path(&run);
    kill_starter_then_worker(&mut starter, root);
    wait_until(
        || (queue.lease_liveness(&lease) == Liveness::Retiring).then_some(()),
        || {
            format!(
                "expected an empty slice, got {:?}",
                queue.lease_liveness(&lease)
            )
        },
    );
    let report = collect(&sample, &host);
    assert_eq!(
        report["removed_containers"].as_array().unwrap().len(),
        2,
        "{report}"
    );
    assert!(queue.scan().unwrap().leases.is_empty());
    assert_no_workers(&sample);
}

fn kill_starter_then_worker(starter: &mut Starter, root: &Path) {
    use std::io::Write;
    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("release"))
        .unwrap();
    starter.child.kill().unwrap();
    starter.child.wait().unwrap();
    writeln!(release, "release").unwrap();
}

pub(super) fn assert_no_workers(sample: &Sample) {
    let home = sample.home.path().join("fastgate");
    let db_dir = fastgate_store::Area::Db.path(&home);
    assert!(db_dir.is_dir());
    let report = sample.run_env(
        &["db", "status", "--json"],
        &[("DOCKER_HOST", &docker_host())],
    );
    let status = assert_json_exit(&report, 0);
    let db = &status["db"];
    assert_eq!(db["docker"], true);
    assert_eq!(db["stray_containers"], serde_json::json!([]));
    // Stopped servers keep empty folders and status still lists those folders.
    assert!(
        db["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["shards"] == serde_json::json!([])),
        "{db}"
    );
    assert!(
        fastgate_db::status::home_containers(&db_dir)
            .unwrap()
            .is_empty()
    );
}

fn configure_kill(sample: &Sample, wait: bool) {
    if wait {
        sample.write("hold", "");
    }
    let binary = env!("CARGO_BIN_EXE_fastgate");
    let config = format!(
        r#"
[target.py]
runner = "pytest"
database = "d"
worker-urls-env = "WORKER_URLS"
parallel = false
split = false
cache-inputs = "never"
budget = "30s"
[database.d]
image = "postgres:19.0-alpine"
schemas = ["test_d"]
inputs = ["m.sql"]
build-template = ["sh", "kill-worker.sh", "{binary}"]
"#
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write(
        "kill-worker.sh",
        r#"
set -eu
if test -e hold; then
    mkfifo release
    echo ready > ready
    read -r token < release
    test "$token" = release
fi
test "/proc/$PPID/exe" -ef "$1"
echo killed > killed
kill -KILL "$PPID"
"#,
    );
    sample.write("test_db.py", "def test_unreachable(): assert False");
    commit(sample.dir.path(), "a failed pool worker");
}

/// A worker that ended with its report keeps it when its private servers then fail to retire:
/// the run and the gate show what finished, beside the cleanup error, and pass nothing.
#[test]
fn a_cleanup_that_fails_after_the_worker_keeps_its_verdicts() {
    for command in [
        &["run", "py", "--json"][..],
        &["gate", "--all", "--json"][..],
    ] {
        let (sample, _fixture) = database_sample();
        let host = docker_host();
        configure_held(&sample);
        let mut started = sample.kept_command();
        started
            .env("FG_TEST_COLD_MEMORY_MIB", "4096")
            .env("DOCKER_HOST", &host)
            .args(command);
        let out = fail_cleanup(&sample, &host, &mut started);
        let last = sample.run_env(&["last", "--json"], &[("DOCKER_HOST", &host)]);
        let last: serde_json::Value = serde_json::from_slice(&last.stdout).unwrap();
        let report = &last["last"]["report"];
        assert_eq!(out.status.code(), Some(3), "{last}");
        assert_eq!(report["exit_code"], 3, "{report}");
        let causes = report["diagnostics"].to_string();
        assert!(
            causes.contains("could not retire the worker's database run"),
            "{report}"
        );
        if command[0] == "run" {
            let row = crate::common::target(report, "py");
            assert_ne!(row["status"], serde_json::Value::Null, "{report}");
        } else {
            let rungs = report["rungs"].as_array().unwrap();
            assert!(
                rungs.iter().any(|rung| rung["status"] != "not-run"),
                "{report}"
            );
        }
    }
}

/// An audit keeps the test verdict and explains why the run could not release its memory.
#[test]
fn a_read_audit_reports_failed_pool_cleanup_beside_the_verdict() {
    let json = audit_with_failed_cleanup(true);
    let report = assert_json_exit(&json, 0);
    // This record blocks the worker's own close as well as the supervisor's retry.
    assert_eq!(report["reads"]["run"]["status"], "not_run", "{report}");
    assert_eq!(report["reads"]["run"]["exit_code"], 3, "{report}");
    let warning = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG7011")
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(warning["severity"], "warning");
    assert!(
        warning["cause"]
            .as_str()
            .unwrap()
            .contains("could not retire the worker's database run")
    );
    assert!(
        warning["notes"]
            .to_string()
            .contains("fastgate db gc --stop")
    );

    let text = audit_with_failed_cleanup(false);
    assert!(text.status.success());
    assert!(crate::common::stdout(&text).contains("(not_run)"));
    let err = crate::common::stderr(&text);
    assert!(
        err.contains("could not retire the worker's database run"),
        "{err}"
    );
    assert!(err.contains("External memory is still charged"), "{err}");
    assert!(err.contains("fastgate db gc --stop"), "{err}");
}

fn audit_with_failed_cleanup(json: bool) -> std::process::Output {
    let (sample, _fixture) = database_sample();
    let host = docker_host();
    super::selection::setup_audit(
        &sample,
        "mkfifo release && echo ready > ready && read -r token < release",
    );
    let mut command = sample.kept_command();
    command
        .envs([crate::common::FIXED_QUEUE])
        .env("DOCKER_HOST", &host)
        .args(["check", "--reads", "py"]);
    if json {
        command.arg("--json");
    }
    fail_cleanup(&sample, &host, &mut command)
}

/// Block retirement until the report is written, then recover only this fixture's pool.
fn fail_cleanup(
    sample: &Sample,
    host: &str,
    command: &mut std::process::Command,
) -> std::process::Output {
    let root = sample.dir.path();
    let path = sample.home.path().join("report");
    let stdout = std::fs::File::create(&path).unwrap();
    let mut starter = Starter::with_stdout(command, root, stdout.into());
    starter.wait_for(&root.join("ready"), "the private servers to start");
    let planted = plant_unreadable_closing(sample);
    std::fs::write(root.join("release"), "release\n").unwrap();
    let mut out = starter.finish();
    for path in planted {
        std::fs::remove_file(path).unwrap();
    }
    collect(sample, host);
    assert_no_workers(sample);
    out.stdout = std::fs::read(path).unwrap();
    out
}

/// The run's first template build waits for the test, then every build succeeds.
fn configure_held(sample: &Sample) {
    let config = r#"
[gate]
without = ["lint", "typecheck"]
[target.py]
runner = "pytest"
database = "d"
worker-urls-env = "WORKER_URLS"
parallel = false
split = false
cache-inputs = "never"
budget = "30s"
[database.d]
image = "postgres:19.0-alpine"
schemas = ["test_d"]
inputs = ["m.sql"]
build-template = ["sh", "hold.sh"]
"#;
    sample.write("fastgate.toml", &bounded(config));
    sample.write(
        "hold.sh",
        // Each shard builds the template; only the first waits for the test.
        "set -eu\nif mkfifo release 2>/dev/null; then\n    echo ready > ready\n    read -r token < release\nfi\n",
    );
    sample.write("test_db.py", "def test_unreachable(): assert False");
    commit(sample.dir.path(), "a held template build");
}

/// A cleanup record that cannot be read, on each of the run's servers, so their retirement
/// refuses rather than guess.
fn plant_unreadable_closing(sample: &Sample) -> Vec<std::path::PathBuf> {
    let db_dir = fastgate_store::Area::Db.path(&sample.home.path().join("fastgate"));
    let planted: Vec<_> = std::fs::read_dir(&db_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|server| server.join("runs").is_dir())
        .map(|server| server.join("runs/0000000000000000.closing"))
        .collect();
    assert!(
        !planted.is_empty(),
        "no server folder under {}",
        db_dir.display()
    );
    for path in &planted {
        std::fs::write(path, "not a run file").unwrap();
    }
    planted
}

/// A private server is its run's alone, so once the run has ended it goes whole, with whatever its
/// tests left on it, also a database named after the run's copies as pytest-xdist names them.
#[test]
fn a_private_server_retires_whole_with_what_its_tests_left() {
    let (sample, _fixture) = database_sample();
    let host = docker_host();
    configure_held(&sample);
    let mut started = sample.kept_command();
    started
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .env("DOCKER_HOST", &host)
        .args(["run", "py", "--json"]);
    let mut starter = Starter::spawn(&mut started, sample.dir.path());
    starter.wait_for(&sample.dir.path().join("ready"), "the private servers");
    leave_a_worker_database(&sample, &host);
    std::fs::write(sample.dir.path().join("release"), "release\n").unwrap();
    starter.finish();
    let last = sample.run_env(&["last", "--json"], &[("DOCKER_HOST", &host)]);
    let causes = serde_json::from_slice::<serde_json::Value>(&last.stdout).unwrap()["last"]
        ["report"]["diagnostics"]
        .to_string();
    assert!(!causes.contains("FG7011"), "{causes}");
    assert_no_workers(&sample);
}

/// A database on each of the run's servers, named as pytest-xdist names a worker's own: after a
/// copy of the run, plus `_gw0`. No copy owns it and no lease names it.
fn leave_a_worker_database(sample: &Sample, host: &str) {
    let status = sample.run_env(&["db", "status", "--json"], &[("DOCKER_HOST", host)]);
    let status = assert_json_exit(&status, 0);
    let shards: Vec<_> = status["db"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|server| server["shards"].as_array().unwrap())
        .collect();
    assert!(!shards.is_empty(), "{status}");
    for shard in shards {
        let run = shard["runs"][0]["run"]
            .as_str()
            .unwrap_or_else(|| panic!("{status}"));
        let name = format!("fgc_{run}_{}_gw0", "0".repeat(32));
        let made = std::process::Command::new("docker")
            .env("DOCKER_HOST", host)
            .args(["exec", shard["container"].as_str().unwrap()])
            .args(["psql", "-U", "fastgate", "-d", "postgres", "-c"])
            .arg(format!("CREATE DATABASE \"{name}\""))
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
    }
}
