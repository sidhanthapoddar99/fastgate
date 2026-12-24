use super::*;
use crate::server::{self, Spec};
use fastgate_queue::machine::procs;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitOptions, pidfd_send_signal, waitpid};
use std::process::Command;
use std::time::Duration;

const READY_PATH: &str = "FG_DB_FIXTURE_OWNER_READY";

#[test]
fn an_owned_fixture_can_be_swept_safely_while_its_containers_retire() {
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    fs::create_dir_all(&runtime).expect("runtime directory");
    let registry = tempfile::tempdir_in(runtime).expect("private registry");
    let path = registry.path().join("a".repeat(32));
    fs::create_dir(&path).expect("fixture directory");
    let _owner = locked(&path.join(OWNER), Mode::Exclusive).unwrap();

    retire(&path, Some(registry.path()), || {
        let _other = lock::try_acquire(&registry.path().join(REGISTRY), Mode::Exclusive)
            .unwrap()
            .expect("another fixture can acquire the registry during slow container cleanup");
        assert!(
            lock::try_acquire(&path.join(LAUNCH), Mode::Shared)
                .unwrap()
                .is_none(),
            "the retiring fixture still fences new launches of its own containers"
        );
        sweep(registry.path())?;
        assert!(path.is_dir(), "the sweep skipped the still-owned fixture");
        Ok(())
    })
    .unwrap();
    assert!(!path.exists());
}

#[test]
fn dropping_a_starter_reaps_it_and_stops_an_interrupt_ignoring_grandchild() {
    let root = tempfile::tempdir().expect("fixture root");
    let ready = root.path().join("grandchild.pid");
    let mut starter = Starter::spawn(&mut stubborn_grandchild(&ready), root.path());
    // This test exercises the escalation, independent of the normal starter's grace period.
    starter.interrupt_grace = Duration::from_millis(100);
    starter.wait_for(
        &ready,
        "the interrupt-ignoring grandchild to publish its PID",
    );
    let leader = Pid::from_child(&starter.child);
    let pid = fs::read_to_string(&ready).unwrap().parse().unwrap();
    let grandchild = procs::pin(pid).expect("pin the fixture grandchild");
    drop(starter);
    let stopped = procs::exited_within(&grandchild, Duration::ZERO).expect("grandchild status");
    if !stopped {
        // Keep a failed regression from leaving the fixture running.
        pidfd_send_signal(&grandchild, Signal::KILL).expect("stop the failed fixture");
        assert!(procs::exited_within(&grandchild, Duration::from_secs(5)).unwrap());
    }
    assert_eq!(
        waitpid(Some(leader), WaitOptions::NOHANG).unwrap_err(),
        Errno::CHILD
    );
    assert!(
        stopped,
        "starter teardown returned with its grandchild still running"
    );
}

fn stubborn_grandchild(ready: &Path) -> Command {
    let mut command = Command::new("sh");
    command
        .args([
            "-eu",
            "-c",
            r#"
sh -eu -c '
  trap "" INT
  printf "%s" "$$" > "$1.tmp"
  mv "$1.tmp" "$1"
  exec sleep 60
' sh "$1" &
wait
"#,
            "sh",
        ])
        .arg(ready);
    command
}

fn start(fixture: &Fixture) -> String {
    let spec = Spec {
        image: "postgres:19.0-alpine".into(),
        initdb_args: vec!["--no-data-checksums".into()],
        settings: vec![],
        container_named: false,
        shards: 1,
        max_connections: 32,
        memory: "256m".into(),
        tmpfs: "128m".into(),
    };
    let server = server::ensure(&fixture.path().join("db"), &spec).expect("throwaway server");
    server.record.shards[0].container_id.clone()
}

#[test]
fn reaping_a_killed_fixture_keeps_a_live_fixtures_container() {
    let current = Fixture::new().expect("live fixture");
    let current_id = start(&current);
    let ready = current.path().join("child-ready");
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args([
            "test_fixture::tests::fixture_owner_process",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env(READY_PATH, &ready);
    let mut process = Starter::spawn(&mut command, current.path());
    process.wait_for(&ready, "the fixture owner to publish its running shard");
    let lost = fs::read_to_string(ready).expect("started shard ID");
    assert!(docker::inspect(&lost).unwrap().unwrap().running);
    process
        .child
        .kill()
        .expect("kill owner before its destructor");
    process.child.wait().expect("reap owner");

    let _next = Fixture::new().expect("next fixture recovers the stopped owner");
    assert!(docker::inspect(&lost).unwrap().is_none());
    assert!(docker::inspect(&current_id).unwrap().unwrap().running);
    drop(current);
    assert!(docker::inspect(&current_id).unwrap().is_none());
}

#[test]
#[ignore = "launched by the killed-owner regression"]
fn fixture_owner_process() {
    let ready = PathBuf::from(std::env::var_os(READY_PATH).expect("parent's readiness path"));
    let fixture = Fixture::new().expect("child fixture");
    fs::write(ready.with_extension("tmp"), start(&fixture)).expect("started shard");
    fs::rename(ready.with_extension("tmp"), ready).expect("publish readiness");
    loop {
        std::thread::park();
    }
}
