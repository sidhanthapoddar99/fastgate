use super::*;
use crate::server::{self, Spec};
use std::process::Command;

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
