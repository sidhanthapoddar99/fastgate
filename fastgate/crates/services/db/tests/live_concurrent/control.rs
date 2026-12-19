use super::*;

pub(super) fn control_connection_owns_its_handouts(root: &Path) {
    use std::os::unix::net::UnixStream;

    let db = database(root, &home().marks());
    let session = common::open(&home().db_dir(), &db).expect("session");
    let control = Control::start(&session.file).expect("control");
    let path = control.path().to_path_buf();
    let mut client = UnixStream::connect(&path).expect("client");
    let first = socket_action(
        &mut client,
        serde_json::json!({"operation":"copy","case":"one"}),
    );
    let name = first["copy"]["name"].as_str().expect("copy");
    let foreign = std::process::Command::new(me())
        .args(helper_args(HELPER))
        .env("FG_HELPER", "control-foreign-drop")
        .env("FG_CONTROL_PATH", &path)
        .env("FG_CONTROL_COPY", name)
        .status()
        .expect("foreign client");
    assert!(foreign.success());
    let action = serde_json::json!({"operation":"drop","name":name});
    assert_eq!(socket_action(&mut client, action)["result"], "dropped");
    let second = socket_action(
        &mut client,
        serde_json::json!({"operation":"copy","case":"two"}),
    );
    let second_name = second["copy"]["name"].as_str().expect("copy");
    assert_ne!(second_name, name);
    disconnect(&mut client, &path);
    assert!(
        fastgate_db::lease::Lease::path(&session.file.cases_dir, second_name).is_file(),
        "an ended socket cannot authorize dropping a borrower's copy"
    );
    control
        .close()
        .expect("close with an idle persistent client");
    assert!(!path.exists());
    assert!(session.close().failures.is_empty());
}

fn disconnect(client: &mut std::os::unix::net::UnixStream, path: &Path) {
    use std::io::{ErrorKind, Read};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    client.shutdown(Shutdown::Write).unwrap();
    client
        .set_read_timeout(Some(Duration::from_millis(25)))
        .unwrap();
    wait_until(
        || {
            let _wake_accept = UnixStream::connect(path).unwrap();
            match client.read(&mut [0]) {
                Ok(0) => Some(()),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
                other => panic!("unexpected control reply after closing: {other:?}"),
            }
        },
        || "control did not retire the closed peer".into(),
    );
}

pub(super) fn parked_worker_copy_yields_its_active_slot(root: &Path) {
    use std::os::unix::net::UnixStream;

    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 1,
            connections_per_case: 5,
        }),
        createdb_cases: vec!["privileged".into(), "other-privileged".into()],
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &database(root, &home().marks()), &options)
        .expect("one active slot");
    let control = Control::start(&session.file).unwrap();
    let mut worker = UnixStream::connect(control.path()).unwrap();
    let mut foreign = UnixStream::connect(control.path()).unwrap();
    let copied = socket_worker_copy(&mut worker);
    assert_eq!(copied["result"], "copied");
    assert_eq!(
        socket_worker_copy(&mut worker)["copy"]["name"],
        copied["copy"]["name"]
    );
    let schema = park_worker_copy(&session, &mut worker, &mut foreign, &copied);
    resume_after_dedicated_case(&mut worker, &copied, &schema);

    let name = copied["copy"]["name"].as_str().unwrap();
    assert_eq!(socket_transition(&mut worker, "park", name), "parked");
    let privileged = socket_copy(&mut foreign, "other-privileged");
    let privileged = privileged["copy"]["name"].as_str().unwrap();
    assert_eq!(socket_transition(&mut foreign, "park", privileged), "error");
    assert_ne!(privileged, name);
    drop(worker);
    drop(foreign);
    control.close().unwrap();
    let cases = session.file.cases_dir.clone();
    assert!(session.close().failures.is_empty());
    assert!(fastgate_db::lease::list(&cases).unwrap().is_empty());
}

fn park_worker_copy(
    session: &Session,
    worker: &mut std::os::unix::net::UnixStream,
    foreign: &mut std::os::unix::net::UnixStream,
    copied: &serde_json::Value,
) -> String {
    let name = copied["copy"]["name"].as_str().unwrap();
    let url = copied["copy"]["urls"][0].as_str().unwrap();
    let mut conn = connect(url);
    assert!(
        conn.execute("CREATE DATABASE worker_cannot_create")
            .is_err()
    );
    let schema = fastgate_db::wire::ident(copied["copy"]["schemas"][0].as_str().unwrap());
    conn.execute(&format!(
        "CREATE TABLE {schema}.retained (id integer); INSERT INTO {schema}.retained VALUES (42)"
    ))
    .unwrap();
    assert_eq!(socket_transition(foreign, "park", name), "error");
    assert_eq!(socket_copy(worker, "privileged")["result"], "error");
    assert_eq!(socket_transition(worker, "park", name), "parked");
    assert_eq!(socket_worker_copy(worker)["result"], "error");
    assert!(conn.query("SELECT 1").is_err());
    let lease = fastgate_db::lease::Lease::read(&fastgate_db::lease::Lease::path(
        &session.file.cases_dir,
        name,
    ))
    .unwrap();
    assert!(
        fastgate_db::wire::Conn::connect(
            &lease
                .copy(&session.file)
                .target(session.file.ports[lease.shard], name)
        )
        .is_err()
    );
    schema
}

fn resume_after_dedicated_case(
    worker: &mut std::os::unix::net::UnixStream,
    copied: &serde_json::Value,
    schema: &str,
) {
    let name = copied["copy"]["name"].as_str().unwrap();
    let url = copied["copy"]["urls"][0].as_str().unwrap();
    let case = socket_copy(worker, "privileged");
    let dedicated = case["copy"]["name"].as_str().unwrap();
    assert_ne!(name, dedicated);
    assert_eq!(socket_transition(worker, "resume", name), "error");
    assert_eq!(socket_transition(worker, "drop", dedicated), "dropped");
    assert_eq!(socket_transition(worker, "resume", name), "resumed");
    assert_eq!(
        socket_worker_copy(worker)["copy"]["name"],
        copied["copy"]["name"]
    );
    assert_eq!(
        connect(url)
            .query(&format!("SELECT id FROM {schema}.retained"))
            .unwrap()[0][0]
            .as_deref(),
        Some("42")
    );
}

fn socket_worker_copy(worker: &mut std::os::unix::net::UnixStream) -> serde_json::Value {
    socket_action(worker, serde_json::json!({"operation":"worker-copy"}))
}

fn socket_copy(worker: &mut std::os::unix::net::UnixStream, case: &str) -> serde_json::Value {
    socket_action(worker, serde_json::json!({"operation":"copy","case":case}))
}

fn socket_transition(
    worker: &mut std::os::unix::net::UnixStream,
    operation: &str,
    name: &str,
) -> serde_json::Value {
    socket_action(
        worker,
        serde_json::json!({"operation":operation,"name":name}),
    )["result"]
        .clone()
}

pub(super) fn socket_action(
    stream: &mut std::os::unix::net::UnixStream,
    request: serde_json::Value,
) -> serde_json::Value {
    use std::io::{BufRead, BufReader, Write};
    writeln!(stream, "{request}").expect("write request");
    let mut reply = String::new();
    BufReader::new(stream.try_clone().expect("reader"))
        .read_line(&mut reply)
        .expect("read reply");
    serde_json::from_str(&reply).expect("control reply")
}

pub(super) fn fixture_worker_runs_both_hooks(root: &Path) {
    use fastgate_db::spec::Hook;
    let path = root.join("fixture.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("hook socket");
    let worker = std::thread::spawn(move || {
        let (mut probe, _) = listener.accept().expect("authentication probe");
        assert!(std::io::read_to_string(&mut probe).unwrap().is_empty());
        for phase in ["after-copy", "before-drop", "after-copy"] {
            let (stream, _) = listener.accept().expect("hook connected");
            fixture_message(stream, phase);
        }
    });
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        expand: Default::default(),
        command: vec!["false".into()],
        cases: vec![],
    });
    db.before_drop = Some(Hook {
        expand: Default::default(),
        command: vec!["true".into()],
        cases: vec![],
    });
    let options = SessionOptions {
        hook_socket: Some((path, std::process::id())),
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).expect("session");
    let run = &session.opened.run_file;
    let first = handout::copy(run, Some("suite::worker")).expect("first copy");
    handout::drop(run, &first.name).expect("worker cleanup");
    let log = std::fs::read_to_string(session.file.cases_dir.join(format!("{}.log", first.name)))
        .expect("timing log");
    assert!(log.contains("\"proof_us\":7"));
    let second = handout::copy(run, Some("suite::worker")).expect("second copy");
    worker.join().expect("fixture worker ends");
    handout::drop(run, &second.name).expect("fallback cleanup");
    assert!(session.close().failures.is_empty());
}

fn fixture_message(mut stream: std::os::unix::net::UnixStream, phase: &str) {
    use std::io::{BufRead, BufReader, Write};
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .expect("hook message");
    let request: serde_json::Value = serde_json::from_str(&line).expect("hook JSON");
    assert_eq!(request["phase"], phase);
    assert_eq!(request["case"], "suite::worker");
    assert_eq!(request["environment"]["PGDATABASE"], request["name"]);
    assert_eq!(request["schemas"].as_array().unwrap().len(), 1);
    assert_eq!(request["urls"].as_array().unwrap().len(), 1);
    writeln!(stream, "{{\"ok\":true,\"timings\":{{\"proof_us\":7}}}}").expect("hook reply");
}

pub(super) fn a_partial_hook_cannot_block_control_close(root: &Path) {
    use fastgate_db::spec::Hook;
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = root.join("partial-hook.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (ready, partial) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let (mut probe, _) = listener.accept().unwrap();
        assert!(std::io::read_to_string(&mut probe).unwrap().is_empty());
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(12)))
            .unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        assert!(!line.is_empty());
        stream.write_all(b"{").unwrap();
        ready.send(()).unwrap();
        match stream.read(&mut [0]) {
            Ok(0) => {}
            // Closing with an unread partial reply can reset the peer.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
            other => panic!("the exchange was not cancelled: {other:?}"),
        }
    });
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        expand: Default::default(),
        command: vec!["false".into()],
        cases: vec![],
    });
    let options = SessionOptions {
        hook_socket: Some((path, std::process::id())),
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).unwrap();
    let control = fastgate_db::control::Control::start(&session.file).unwrap();
    let mut client = UnixStream::connect(control.path()).unwrap();
    writeln!(client, "{{\"operation\":\"copy\",\"case\":null}}").unwrap();
    wait_until(
        || match partial.try_recv() {
            Ok(()) => Some(()),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(e) => panic!("could not run the hook fixture: {e}"),
        },
        || "the hook fixture did not send its partial reply".into(),
    );
    let closing = Instant::now();
    control.close().unwrap();
    assert!(closing.elapsed() < Duration::from_secs(6));
    worker.join().unwrap();
    let run = session.file.clone();
    let leases = fastgate_db::lease::list(&run.cases_dir).unwrap();
    assert_eq!(leases.len(), 1);
    let closed = session.close();
    assert_eq!(closed.failures.len(), 1);
    assert!(closed.failures[0].cause.contains("did not acknowledge"));
    // The test owns the unscoped listener and has joined its only worker. Confirm that receipt
    // for this fixture so the disposable server can be collected.
    let mut lease: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&leases[0]).unwrap()).unwrap();
    lease["hook_in_flight"] = serde_json::json!(false);
    std::fs::write(&leases[0], serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(
        fastgate_db::finish_run(
            &run,
            common::borrowers(&common::queue_store(&home().db_dir()))
        )
        .failures
        .is_empty()
    );
}
