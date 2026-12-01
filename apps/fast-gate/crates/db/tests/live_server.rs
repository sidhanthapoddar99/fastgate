//! The server's containers against real Docker: where its data lives, how it is found again, and
//! which containers the broker may remove. Docker and the pinned image are required, and the test
//! fails without them, because a broker test that could not run must never pass.
//!
//! It uses a home of its own under the build's temporary folder, apart from the other live tests,
//! and stops its server at the end, even after a panic.

use crate::common;

use crate::common::Home;
use fast_gate_db::gc::Stop;
use fast_gate_db::ident;
use fast_gate_db::server::{self, Spec};
use fast_gate_db::wire::Conn;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const IMAGE: &str = "postgres:19.0-alpine";

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("server"))
}

fn db_dir() -> PathBuf {
    home().db_dir()
}

fn spec() -> Spec {
    Spec {
        image: IMAGE.into(),
        initdb_args: vec!["--no-data-checksums".into()],
        settings: vec![],
        shards: 1,
        max_connections: 50,
        memory: "512m".into(),
        tmpfs: "256m".into(),
    }
}

fn docker(args: &[&str]) -> (bool, String) {
    let out = Command::new("docker").args(args).output().expect("docker");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    )
}

#[test]
fn the_server_is_found_only_as_recorded_and_only_its_own_containers_go() {
    if !common::in_fixture_queue(
        "live_server::the_server_is_found_only_as_recorded_and_only_its_own_containers_go",
    ) {
        return;
    }
    let dir = db_dir();
    std::fs::create_dir_all(&dir).expect("home");

    let s = server::ensure(&dir, &spec()).expect("a server");
    data_lives_on_its_own_tmpfs(&s);
    let identity = s.identity.to_string();
    let first = s.record.shards[0].clone();
    drop(s);

    a_port_docker_does_not_map_to_the_record_is_never_reached(&dir, &first);
    a_stray_goes_and_a_held_server_stays(&dir);
    a_record_in_another_format_is_left_alone(&dir, &identity);
    a_container_holding_our_name_is_left_alone(&dir, &identity);
}

fn data_lives_on_its_own_tmpfs(s: &server::Server) {
    let mut c = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let rows = c.query("SHOW data_directory").expect("a setting");
    assert_eq!(rows[0][0].as_deref(), Some("/var/lib/fastgate/data"));
    let id = &s.record.shards[0].container_id;
    let (ok, fs) = docker(&[
        "exec",
        id,
        "stat",
        "-f",
        "-c",
        "%T",
        "/var/lib/fastgate/data",
    ]);
    assert!(ok);
    assert_eq!(fs, "tmpfs", "the data directory is on the capped tmpfs");
    let (_, args) = docker(&["inspect", "--format", "{{json .Args}} {{json .Path}}", id]);
    assert!(
        !args.contains(&s.password),
        "the password is not an argument"
    );
}

/// A mismatched port gives no authority to connect to it or discard the recorded shard.
fn a_port_docker_does_not_map_to_the_record_is_never_reached(
    dir: &std::path::Path,
    first: &server::Shard,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("addr").port();
    listener.set_nonblocking(true).expect("nonblocking");
    let reached = Arc::new(AtomicUsize::new(0));
    let counter = reached.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopping = stop.clone();
    let watcher = std::thread::spawn(move || {
        while !stopping.load(Ordering::Relaxed) {
            if listener.accept().is_ok() {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let folder = server_folder(dir);
    let path = folder.join("server.json");
    let text = std::fs::read_to_string(&path).expect("record");
    let tampered = text.replace(
        &format!("\"port\": {}", first.port),
        &format!("\"port\": {port}"),
    );
    assert_ne!(text, tampered, "the record names the port");
    std::fs::write(&path, tampered).expect("tamper");
    let result = server::ensure(dir, &spec());
    std::fs::write(&path, text).expect("restore record");
    stop.store(true, Ordering::Relaxed);
    watcher.join().expect("joined");
    assert_eq!(
        reached.load(Ordering::Relaxed),
        0,
        "the stale port was never reached"
    );
    assert!(result.is_err(), "an unverified shard is preserved");
    assert!(docker(&["inspect", &first.container_id]).0);
}

fn a_stray_goes_and_a_held_server_stays(dir: &std::path::Path) {
    let held = server::ensure(dir, &spec()).expect("the server");
    let tag = server::home_tag(dir);
    let (ok, stray) = docker(&[
        "create",
        "--name",
        "fastgate-pg-live-stray",
        "--label",
        &format!("fastgate.db.home={tag}"),
        "--label",
        "fastgate.db.identity=aaaaaaaaaaaa",
        "--label",
        &common::fixture_label(),
        "--memory",
        "256m",
        IMAGE,
    ]);
    assert!(ok, "a stray");
    let report = common::collect(dir, Stop::Unheld).expect("collected");
    assert!(
        report.not_collected.is_empty(),
        "{:?}",
        report.not_collected
    );
    assert!(
        report
            .removed_containers
            .contains(&"fastgate-pg-live-stray".to_owned())
    );
    assert!(!docker(&["inspect", &stray]).0, "the stray is gone");
    let (ok, running) = docker(&[
        "inspect",
        "--format",
        "{{.State.Running}}",
        &held.record.shards[0].container_id,
    ]);
    assert!(ok && running == "true", "a server a run holds stays");
    drop(held);
}

/// A server record another fast-gate wrote is refused by `ensure` and reported by `gc`, and its
/// container stays.
fn a_record_in_another_format_is_left_alone(dir: &std::path::Path, identity: &str) {
    let folder = dir.join(identity);
    let path = folder.join("server.json");
    let saved = std::fs::read(&path).expect("record");
    let container = server::read_record(&folder)
        .expect("reads")
        .expect("a record")
        .shards[0]
        .container_id
        .clone();
    std::fs::write(&path, br#"{"format": 99}"#).expect("write");
    let refused = server::ensure(dir, &spec()).expect_err("another format");
    assert_eq!(refused.code.id, "FG7011", "{}", refused.cause);
    let report = common::collect(dir, Stop::Unheld).expect("collected");
    assert!(!report.not_collected.is_empty());
    assert_eq!(report.errors.len(), report.not_collected.len());
    assert!(docker(&["inspect", &container]).0, "its container stays");
    std::fs::write(&path, saved).expect("restore");
}

/// With no server running, a container the broker did not make takes the name its first shard
/// would get. The start fails with NAME_TAKEN and leaves that container alone.
fn a_container_holding_our_name_is_left_alone(dir: &std::path::Path, identity: &str) {
    let report = common::collect(dir, Stop::Unheld).expect("stopped");
    assert_eq!(report.stopped_servers, vec![identity.to_owned()]);
    let name = format!(
        "{}{}-{identity}-0",
        ident::CONTAINER_PREFIX,
        server::home_tag(dir)
    );
    let (ok, foreign) = docker(&[
        "create",
        "--name",
        &name,
        "--label",
        &common::fixture_label(),
        IMAGE,
    ]);
    assert!(ok, "a foreign container");
    let refused = server::ensure(dir, &spec()).expect_err("the name is taken");
    let kept = docker(&["inspect", &foreign]).0;
    let _ = docker(&["rm", "-f", &foreign]);
    assert_eq!(refused.code.id, "FG7018", "{}", refused.cause);
    assert!(kept, "the foreign container was left alone");
}

fn server_folder(dir: &std::path::Path) -> PathBuf {
    std::fs::read_dir(dir)
        .expect("home")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("server.json").exists())
        .expect("a server folder")
}
