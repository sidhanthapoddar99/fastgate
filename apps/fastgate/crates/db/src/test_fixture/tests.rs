use super::*;
use crate::server::{self, Spec};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const READY_PATH: &str = "FG_DB_FIXTURE_OWNER_READY";

fn start(fixture: &Fixture) -> String {
    let spec = Spec {
        image: "postgres:19.0-alpine".into(),
        initdb_args: vec!["--no-data-checksums".into()],
        settings: vec![],
        shards: 1,
        max_connections: 32,
        memory: "256m".into(),
        tmpfs: "128m".into(),
    };
    let server = server::ensure(&fixture.path().join("db"), &spec).expect("throwaway server");
    server.record.shards[0].container_id.clone()
}

struct OwnerProcess(Child);

impl Drop for OwnerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn reaping_a_killed_fixture_keeps_a_live_fixtures_container() {
    let current = Fixture::new().expect("live fixture");
    let current_id = start(&current);
    let ready = current.path().join("child-ready");
    let process = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "test_fixture::tests::fixture_owner_process",
            "--exact",
            "--ignored",
        ])
        .env(READY_PATH, &ready)
        .spawn()
        .expect("owner process");
    let mut process = OwnerProcess(process);
    let lost = wait_for_shard(&mut process.0, &ready);
    assert!(docker::inspect(&lost).unwrap().unwrap().running);
    process.0.kill().expect("kill owner before its destructor");
    process.0.wait().expect("reap owner");

    let _next = Fixture::new().expect("next fixture recovers the stopped owner");
    assert!(docker::inspect(&lost).unwrap().is_none());
    assert!(docker::inspect(&current_id).unwrap().unwrap().running);
    drop(current);
    assert!(docker::inspect(&current_id).unwrap().is_none());
}

fn wait_for_shard(process: &mut Child, ready: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(id) = fs::read_to_string(ready) {
            return id;
        }
        assert!(
            process.try_wait().unwrap().is_none(),
            "fixture owner exited early"
        );
        assert!(
            Instant::now() < deadline,
            "fixture owner did not start a shard"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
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
