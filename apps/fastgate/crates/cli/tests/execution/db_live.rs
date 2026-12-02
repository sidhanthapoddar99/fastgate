//! `db session` and `wrap-db` as a parent sees them: a test killed by a signal ends the wrapper, and
//! then the session, by the same signal, and an exit code comes back unchanged. Docker and the
//! pinned PostgreSQL image are required, and the test fails without them. It uses a home of its
//! own and stops its server at the end.

use crate::common::Sample;
use fastgate_db::test_fixture::Fixture;
use fastgate_queue::{RunId, Store, TreeState};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

mod pool;
mod startup;

use startup::Starter;

const DATABASE: &str = r#"
[share]
memory = "512MiB"

[database.d]
image = "postgres:19.0-alpine"
schemas = ["test_d"]
inputs = ["m.sql"]
build-template = ["sh", "-c", "true"]
"#;

/// The Docker endpoint of this user's context. The sample runs with a cleared environment and a
/// home of its own, where the docker CLI would find no context.
fn docker_host() -> String {
    if let Some(h) = std::env::var_os("DOCKER_HOST") {
        return h.to_string_lossy().into_owned();
    }
    let out = std::process::Command::new("docker")
        .args([
            "context",
            "inspect",
            "--format",
            "{{.Endpoints.docker.Host}}",
        ])
        .output()
        .expect("docker runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn a_wrapper_passes_its_tests_end_on_as_it_came() {
    let (s, _fixture) = database_sample();
    let me = env!("CARGO_BIN_EXE_fastgate");
    let host = docker_host();
    let env = [("DOCKER_HOST", host.as_str())];
    let session = |test: &str| {
        s.run_env(
            &["db", "session", "d", "--", me, "wrap-db", "sh", "-c", test],
            &env,
        )
    };
    let killed = session("kill -TERM $$");
    let err = String::from_utf8_lossy(&killed.stderr);
    assert_eq!(killed.status.signal(), Some(15), "{err}");
    assert!(
        err.contains("database run"),
        "the summary came first: {err}"
    );
    let seven = session("exit 7");
    let err = String::from_utf8_lossy(&seven.stderr);
    assert_eq!(seven.status.code(), Some(7), "{err}");
}

#[test]
fn a_database_session_clears_ambient_connections_before_each_launch_mode() {
    let (sample, _fixture) = database_sample();
    let host = docker_host();
    let env = [
        ("DOCKER_HOST", host.as_str()),
        ("PGHOSTADDR", "127.0.0.2"),
        ("PGSERVICE", "dummy-service"),
        ("DATABASE_URL", "host=dummy dbname=dummy"),
        ("ALIAS", "user=dummy dbname=dummy"),
    ];
    for mode in [
        &[][..],
        &[
            "--prepare-worker-slots",
            "--test-threads",
            "1",
            "--connections-per-case",
            "2",
        ][..],
        &["--serve-handouts"][..],
    ] {
        let mut args = vec!["db", "session"];
        args.extend_from_slice(mode);
        args.extend([
            "d",
            "--",
            "sh",
            "-c",
            "test -z \"${PGHOSTADDR+x}${PGSERVICE+x}${DATABASE_URL+x}${ALIAS+x}\"",
        ]);
        let result = sample.run_env(&args, &env);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

fn database_sample() -> (Sample, Fixture) {
    let fixture =
        Fixture::new().unwrap_or_else(|e| panic!("could not run the database fixture: {e}"));
    let s = Sample::with_home(tempfile::tempdir_in(fixture.path()).expect("fixture home"));
    let home = s.home.path().join("fastgate");
    let _ = fastgate_home::atomic::create_dir(&home).unwrap();
    std::fs::write(
        home.join("fastgate.toml"),
        "[db]\nmemory = \"512m\"\ntmpfs = \"256m\"\n",
    )
    .unwrap();
    let config = std::fs::read_to_string(s.dir.path().join("fastgate.toml")).expect("read");
    std::fs::write(s.dir.path().join("fastgate.toml"), config + DATABASE).expect("write");
    std::fs::write(s.dir.path().join("m.sql"), "-- the template's input").expect("write");
    (s, fixture)
}

fn store(s: &Sample) -> Store {
    Store::at(&s.runtime().join("fastgate/queue"))
        .and_then(Store::routed)
        .expect("private queue")
}

fn until(stage: impl Fn() -> String, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "{}", stage());
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn collect(s: &Sample, host: &str) -> serde_json::Value {
    let out = s.run_env(&["db", "gc", "--stop", "--json"], &[("DOCKER_HOST", host)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("gc receipt")["gc"].clone()
}

#[test]
fn a_killed_starter_leaves_template_setup_in_the_admitted_tree() {
    let (sample, _fixture) = database_sample();
    let host = docker_host();
    let dir = sample.dir.path();
    let config = dir.join("fastgate.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace("[\"sh\", \"-c\", \"true\"]", "[\"sh\", \"prepare.sh\"]"),
    )
    .unwrap();
    std::fs::write(
        dir.join("prepare.sh"),
        "touch setup.ready; until test -e setup.release; do sleep .05; done\n",
    )
    .unwrap();
    let mut starter = sample
        .command()
        .env("DOCKER_HOST", &host)
        .args(["db", "session", "d", "--", "true"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until(
        || "setup did not start".into(),
        || dir.join("setup.ready").is_file(),
    );
    let queue = store(&sample);
    let scan = queue.scan().unwrap();
    let run = scan.leases[0].lease.run().clone();
    starter.kill().unwrap();
    starter.wait().unwrap();
    assert_eq!(queue.tree(&run).unwrap(), TreeState::Running);
    assert_eq!(
        collect(&sample, &host)["stopped_servers"],
        serde_json::json!([])
    );
    std::fs::write(dir.join("setup.release"), "").unwrap();
    wait_for_retirement(&queue, &run);
    assert_eq!(
        collect(&sample, &host)["stopped_servers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_wrappers_live_descendant_keeps_its_copy_until_the_run_retires() {
    let (sample, _fixture) = database_sample();
    let host = docker_host();
    let dir = sample.dir.path();
    std::fs::write(dir.join("case.sh"), r#"
        set -eu
        printf '%s' "$FASTGATE_DB_COPY" > copy-name
        (touch borrower.ready; until test -e borrower.release; do sleep .05; done; touch borrower.done) </dev/null >/dev/null 2>&1 &
        until test -e borrower.ready; do sleep .05; done
    "#).unwrap();
    let script = r#"
        set -eu
        printf '%s' "$FASTGATE_DB_RUN_FILE" > run-path
        "$1" wrap-db sh case.sh
        touch wrapper.done
        until test -e borrower.done; do sleep .05; done
    "#;
    let mut starter = sample
        .command()
        .env("DOCKER_HOST", &host)
        .args([
            "db",
            "session",
            "d",
            "--",
            "sh",
            "-c",
            script,
            "sh",
            env!("CARGO_BIN_EXE_fastgate"),
        ])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until(
        || "wrapper did not return".into(),
        || dir.join("wrapper.done").is_file(),
    );
    let run_path = std::fs::read_to_string(dir.join("run-path")).unwrap();
    let run = fastgate_db::RunFile::read(Path::new(&run_path)).unwrap();
    let copy = std::fs::read_to_string(dir.join("copy-name")).unwrap();
    let lease = fastgate_db::lease::Lease::path(&run.cases_dir, &copy);
    assert!(lease.is_file(), "the live descendant retains its lease");
    std::fs::write(dir.join("borrower.release"), "").unwrap();
    let _ = starter.wait().unwrap();
    assert!(!lease.exists(), "the retired session collected the copy");
}

#[test]
fn gc_keeps_a_copy_used_by_a_tree_that_cleared_its_environment() {
    let (s, _fixture) = database_sample();
    let host = docker_host();
    let dir = s.dir.path();
    let mut starter = start_copy_borrower(&s, &host);
    let run = borrower_ready(&mut starter, dir);
    starter.child.kill().expect("kill the session starter");
    starter.child.wait().expect("reap starter");
    let queue = store(&s);
    assert_eq!(
        queue.tree(&run.queue_run).expect("tree"),
        TreeState::Running
    );
    let during = collect(&s, &host);
    std::fs::write(dir.join("release"), "").expect("release the child");
    assert_eq!(during["dropped_copies"], serde_json::json!([]));
    assert_eq!(during["stopped_servers"], serde_json::json!([]));
    wait_for_retirement(&queue, &run.queue_run);
    expire_ordinary_retirement(&queue, &run.queue_run);
    assert_eq!(queue.tree(&run.queue_run).unwrap(), TreeState::Exited);
    let after = collect(&s, &host);
    assert_eq!(after["dropped_copies"].as_array().expect("copies").len(), 1);
    assert_eq!(queue.tree(&run.queue_run).unwrap(), TreeState::Unknown);
}

fn start_copy_borrower(s: &Sample, host: &str) -> Starter {
    let me = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"set -eu
        "$1" db copy > /dev/null
        cat "$FASTGATE_DB_RUN_FILE" > "$2/run.json.tmp"
        mv "$2/run.json.tmp" "$2/run.json"
        exec env -i PATH="$PATH" sh -c 'touch "$1/ready"; until test -e "$1/release"; do sleep .05; done' sh "$2"
    "#;
    Starter::spawn(
        s.command()
            .env("DOCKER_HOST", host)
            .args(["db", "session", "d", "--", "sh", "-c", script, "sh", me])
            .arg(s.dir.path()),
        s.dir.path(),
    )
}

fn borrower_ready(starter: &mut Starter, dir: &Path) -> fastgate_db::RunFile {
    starter.wait_for(
        &dir.join("ready"),
        "the database copy borrower to signal readiness",
    );
    fastgate_db::RunFile::read(&dir.join("run.json")).expect("session run")
}

#[test]
fn a_panicking_borrower_fixture_reaps_its_starter_and_retires_its_scope() {
    use rustix::io::Errno;
    use rustix::process::{Pid, WaitOptions, waitpid};

    let (s, _fixture) = database_sample();
    let mut starter = start_copy_borrower(&s, &docker_host());
    let run = borrower_ready(&mut starter, s.dir.path());
    let queue = store(&s);
    assert_eq!(queue.tree(&run.queue_run).unwrap(), TreeState::Running);
    let pid = Pid::from_child(&starter.child);
    let result = std::panic::catch_unwind(move || {
        let _owned_starter = starter;
        panic!("exercise fixture cleanup during unwinding");
    });
    assert!(result.is_err());
    assert_eq!(
        waitpid(Some(pid), WaitOptions::NOHANG).unwrap_err(),
        Errno::CHILD
    );
    assert_eq!(queue.tree(&run.queue_run).unwrap(), TreeState::Exited);
}

fn wait_for_retirement(queue: &Store, run: &RunId) {
    until(
        || {
            format!(
                "run {run} never reached verified retirement: {:?}, {:?}",
                queue.lease_liveness(&queue.lease_path(run)),
                queue.launch_record(run)
            )
        },
        || queue.settle_retained_tree(run).expect("tree") == TreeState::Exited,
    );
}

fn expire_ordinary_retirement(queue: &Store, run: &RunId) {
    let admission = queue.admission().unwrap();
    queue.reclaim(&admission, &[queue.lease_path(run)]).unwrap();
    drop(admission);
    let retired = queue.root().join("retired").join(format!("{run}.json"));
    std::fs::File::options()
        .write(true)
        .open(&retired)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(8 * 86_400))
        .unwrap();
    std::fs::write(queue.root().join("pruned"), "0\n\n").unwrap();
    queue.cleanup();
    assert!(!retired.exists(), "the normal retirement archive expired");
}

fn tracked_run(path: &Path, child: &mut std::process::Child) -> RunId {
    let log = path.with_file_name("parent.stderr");
    until(
        || format!("{} did not appear", path.display()),
        || {
            if let Some(status) = child.try_wait().expect("parent status") {
                panic!(
                    "parent exited with {status}: {}",
                    std::fs::read_to_string(&log).unwrap_or_default()
                );
            }
            path.exists()
        },
    );
    let value = std::fs::read_to_string(path).expect("run ID");
    RunId::new(value.trim()).expect("tracked run ID")
}

#[test]
fn a_tracked_database_run_retires_alone_and_the_parent_can_cancel_the_next_one() {
    let (s, _fixture) = database_sample();
    let host = docker_host();
    let me = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"set -eu
        for number in 1 2; do
            "$1" db session d -- sh -c '
                sed -n "s/.*\"queue-run\": \"\([^\"]*\)\".*/\1/p" "$FASTGATE_DB_RUN_FILE" > "$1/run-$2.tmp"
                mv "$1/run-$2.tmp" "$1/run-$2"
                until test -e "$1/release-$2"; do sleep .05; done
            ' sh "$2" "$number"
        done
    "#;
    let config = s.dir.path().join("fastgate.toml");
    let text = std::fs::read_to_string(&config).expect("configuration");
    std::fs::write(config, text.replace("512MiB", "2GiB")).expect("room for the parent");
    let parent = RunId::new("parent-db").expect("parent id");
    let mut parent_process = s
        .command()
        .env("DOCKER_HOST", &host)
        .args([
            "queue",
            "exec",
            "--run",
            parent.as_str(),
            "--threads",
            "2",
            "--memory",
            "2GiB",
            "--",
            "sh",
            "-c",
            script,
            "sh",
            me,
        ])
        .arg(s.dir.path())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(s.dir.path().join("parent.stderr")).expect("parent stderr"))
        .spawn()
        .expect("parent");
    let dir = s.dir.path();
    let first = tracked_run(&dir.join("run-1"), &mut parent_process);
    let queue = store(&s);
    assert_nested_charge(&queue, &parent, &first);
    std::fs::write(dir.join("release-1"), "").expect("retire first child");
    let second = tracked_run(&dir.join("run-2"), &mut parent_process);
    assert_ne!(first, second);
    assert_eq!(queue.tree(&first).expect("first tree"), TreeState::Exited);
    assert_eq!(
        queue.tree(&parent).expect("parent tree"),
        TreeState::Running
    );
    assert_nested_charge(&queue, &parent, &second);
    queue.cancel(&parent).expect("cancel parent");
    assert!(!parent_process.wait().expect("parent ends").success());
    assert_eq!(queue.tree(&second).expect("second tree"), TreeState::Exited);
    collect(&s, &host);
}

fn assert_nested_charge(store: &Store, parent: &RunId, child: &RunId) {
    let scan = store.scan().expect("queue");
    let lease = |run: &RunId| {
        &scan
            .leases
            .iter()
            .find(|live| live.lease.run() == run)
            .expect("live lease")
            .lease
    };
    let grant = |run: &RunId| lease(run).grant;
    assert!(lease(parent).ticket.ask.slots.is_empty());
    let slots = &lease(child).ticket.ask.slots;
    assert_eq!(slots.len(), 1, "the broker must charge its connection pool");
    let slot = slots.values().next().unwrap();
    assert!(slot.count > 0 && slot.count == slot.capacity && !slot.per_thread);
    assert_eq!((grant(parent).threads, grant(parent).memory), (2, 2 << 30));
    assert_eq!(grant(child).threads, 1);
    assert!(grant(child).memory > 0 && grant(child).memory < grant(parent).memory);
    let slice = |run: &RunId| {
        store
            .launch_record(run)
            .expect("read launch")
            .expect("launch record")
            .slice_dir
            .expect("owned slice")
    };
    let child_slice = slice(child);
    let parent_slice = slice(parent);
    assert!(child_slice.starts_with(&parent_slice));
    assert_ne!(child_slice, parent_slice);
    let own_memory = std::fs::read_to_string(child_slice.join("memory.max")).expect("memory limit");
    assert_eq!(own_memory.trim(), grant(child).memory.to_string());
    let swap = std::fs::read_to_string(child_slice.join("memory.swap.max")).expect("swap limit");
    assert_eq!(swap.trim(), "0");
}
