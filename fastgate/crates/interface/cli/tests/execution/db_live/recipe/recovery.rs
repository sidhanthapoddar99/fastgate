//! What is left after a drop, a kill, a server that ended and a Docker that does not answer.

use super::*;

/// Each part takes a copy of its own and puts back what it changed, so they share one server.
#[test]
fn a_drop_takes_what_is_left_and_says_when_it_cannot_know() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    a_drop_ends_what_the_test_left_and_may_repeat(&server);
    a_drop_on_a_stopped_server_has_nothing_to_do(&server);
    a_cleanup_without_an_answer_from_docker_fails(&server);
    copies::a_copy_owns_its_database_and_enters_no_other(&server);
}

/// A drop ends what the test left behind, a prepared transaction and an open connection included,
/// and may run again after an interruption.
fn a_drop_ends_what_the_test_left_and_may_repeat(server: &Generation) {
    let url = &server.copy(1, &[])["DATABASE_URL"];
    let left = "BEGIN; INSERT INTO orders VALUES (1); PREPARE TRANSACTION 'left'";
    server.query(url, left).unwrap();
    let (_, database) = url.rsplit_once('/').unwrap();
    let mut open = Command::new("docker")
        .args(["exec", &server.container(), "psql", "-U", "postgres"])
        .args(["-c", "SELECT pg_sleep(60)", database])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..2 {
        run(&mut server.copy_command(1, &["drop"]));
        let left = "SELECT count(*) FROM pg_database WHERE datname LIKE 'copy%'
            UNION ALL SELECT count(*) FROM pg_roles WHERE rolname LIKE 'copy%'
            UNION ALL SELECT count(*) FROM pg_prepared_xacts";
        assert_eq!(server.admin(left), "0\n0\n0");
    }
    assert!(!open.wait().unwrap().success(), "the open session ended");
    // A copy that was never made has nothing to drop.
    run(&mut server.copy_command(9, &["drop"]));
}

/// A server that is gone is no error to clean up after, and a kept one that is gone is not ready.
/// A create whose answer was lost is found by its label.
#[test]
fn a_server_that_is_gone_is_released_and_never_ready() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    run(&mut server.shared(&["ready"]));
    server.copy(1, &[]);
    let state = server.dir.path().join("prepared/server");
    let known = std::fs::read(&state).unwrap();
    std::fs::remove_file(&state).unwrap();
    for _ in 0..2 {
        run(&mut server.shared(&["release"]));
        assert_eq!(server.containers(), "");
    }
    std::fs::write(&state, known).unwrap();
    refused(&mut server.shared(&["ready"]));
    refused(&mut server.copy_command(2, &["copy"]));
    run(&mut server.copy_command(1, &["drop"]));
}

/// The server stops itself after its idle time, so a deleted home leaves nothing running. A copy
/// keeps it, however long its test stays quiet.
#[test]
fn an_unused_server_stops_itself_and_a_copy_keeps_it() {
    let server = Generation::started("", 2);
    run(&mut server.shared(&["seal"]));
    server.copy(1, &[]);
    std::thread::sleep(Duration::from_secs(5));
    assert_ne!(server.containers(), "", "a copy keeps its server");
    run(&mut server.copy_command(1, &["drop"]));
    let deadline = Instant::now() + Duration::from_secs(30);
    let running = || {
        let id = server.container();
        let format = "{{.State.Running}}";
        text(&run(
            Command::new("docker").args(["inspect", "--format", format, &id])
        ))
    };
    while running() == "true" {
        assert!(Instant::now() < deadline, "the idle server still runs");
        std::thread::sleep(Duration::from_millis(200));
    }
    run(&mut server.shared(&["release"]));
    assert_eq!(server.containers(), "");
}

/// The kernel kills in the server's own container, and the release that removes it says so, however
/// soon it comes: Docker itself hears of the kill only a moment after the command has ended.
#[test]
fn a_server_over_its_limit_is_reported_when_it_is_released() {
    let server = Generation::started("", 1800);
    let fill = "head -c 600000000 /dev/zero > /fastgate-data/more";
    let filled = Command::new("docker")
        .args(["exec", &server.container(), "sh", "-c", fill])
        .output()
        .unwrap();
    assert!(!filled.status.success(), "512 MiB held 600 MB");
    let out = run(&mut server.shared(&["release"]));
    let said = text(&out);
    assert!(said.contains("killed for memory"), "{said}");
    assert_eq!(server.containers(), "");
}

/// The kernel kills one process of a kept server, and the server goes on. So the drop works, and
/// only the count since the copy was made shows it. No later copy, use or release has to do with it.
#[test]
fn a_kill_in_a_kept_server_is_told_of_the_copies_it_served() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    let killed = |out: Output| {
        assert!(out.status.success(), "{out:?}");
        text(&out).contains("killed for memory")
    };
    let drop = |n| killed(run(&mut server.copy_command(n, &["drop"])));
    server.copy(1, &[]);
    server.copy(2, &[]);
    assert!(!drop(1), "nothing was killed yet");
    let filled = Command::new("docker")
        .args(["exec", &server.container(), "tail", "/dev/zero"])
        .output()
        .unwrap();
    assert_eq!(filled.status.code(), Some(137), "the kernel ended it");
    server
        .query(&server.copy(3, &[])["DATABASE_URL"], "SELECT 1")
        .unwrap();
    assert!(drop(2), "it was there while the kernel killed");
    assert!(!drop(3), "it was made after that");
    run(&mut server.shared(&["ready"]));
    server.copy(4, &[]);
    assert!(!drop(4));
    assert!(!killed(run(&mut server.shared(&["release"]))));
}

/// A step of `prepare` can pass although the server lost a process.
#[test]
fn a_server_that_lost_a_process_makes_no_template() {
    let server = Generation::started("", 1800);
    let filled = Command::new("docker")
        .args(["exec", &server.container(), "tail", "/dev/zero"])
        .output()
        .unwrap();
    assert_eq!(filled.status.code(), Some(137), "the kernel ended it");
    let said = refused(&mut server.shared(&["seal"]));
    assert!(said.contains("killed for memory"), "{said}");
}

/// A killed copy's SQL runs on inside the server. The drop ends it first, and one that connects only
/// after the drop makes nothing.
#[test]
fn a_copy_killed_half_way_makes_nothing_after_its_drop() {
    let server = Generation::sealed("app_a", "CREATE TABLE orders (id int)");
    // No role can be made while this lock is held, so the copy stops half way.
    let lock = "BEGIN; LOCK pg_authid IN SHARE MODE; SELECT pg_sleep(4)";
    let mut holder = Command::new("docker")
        .args(["exec", &server.container(), "psql", "-XqU", "postgres"])
        .args(["-c", lock])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let waiting = |what: &str, wanted: &str| {
        let sql = format!("SELECT count(*) > 0 FROM pg_stat_activity WHERE {what}");
        let deadline = Instant::now() + Duration::from_secs(30);
        while server.admin(&sql) != wanted {
            assert!(Instant::now() < deadline, "{what} never became {wanted}");
        }
    };
    waiting(
        "query LIKE '%LOCK pg_authid%' AND wait_event = 'PgSleep'",
        "t",
    );
    let mut copy = server.copy_command(1, &["copy"]).spawn().unwrap();
    waiting(
        "query LIKE 'CREATE ROLE%' AND wait_event_type = 'Lock'",
        "t",
    );
    copy.kill().unwrap();
    copy.wait().unwrap();
    run(&mut server.copy_command(1, &["drop"]));
    holder.wait().unwrap();
    waiting("query LIKE 'CREATE%' AND state <> 'idle'", "f");
    let left = "SELECT rolname FROM pg_roles WHERE rolname LIKE 'copy%'
        UNION ALL SELECT datname FROM pg_database WHERE datname LIKE 'copy%'";
    assert_eq!(server.admin(left), "");

    let late = refused(&mut server.copy_command(1, &["copy"]));
    assert!(late.contains("was dropped already"), "{late}");
    assert_eq!(server.admin(left), "");
}

/// A server that died took its clones with it, even while Docker still knows its container.
fn a_drop_on_a_stopped_server_has_nothing_to_do(server: &Generation) {
    server.copy(2, &[]);
    let id = server.container();
    // A container Docker keeps after its end is what a removal still under way looks like.
    let kept = format!("{}-kept", server.id);
    run(Command::new("docker").args(["create", "--name", &kept, IMAGE]));
    let kept_id = text(&run(
        Command::new("docker").args(["inspect", "--format", "{{.Id}}", &kept])
    ));
    let state = server.dir.path().join("prepared/server");
    let known = std::fs::read_to_string(&state).unwrap();
    std::fs::write(&state, known.replace(&id, &kept_id)).unwrap();
    let dropped = server.copy_command(2, &["drop"]).output().unwrap();
    std::fs::write(&state, known).unwrap();
    run(Command::new("docker").args(["rm", "-f", "-v", &kept]));
    assert!(dropped.status.success(), "{dropped:?}");
}

/// Without an answer from Docker nothing is known to be clean, so a cleanup fails. The server's
/// port leads nowhere here, so a `psql` on this machine reaches it no more than Docker does.
fn a_cleanup_without_an_answer_from_docker_fails(server: &Generation) {
    server.copy(3, &[]);
    let state = server.dir.path().join("prepared/server");
    let known = std::fs::read_to_string(&state).unwrap();
    let mut lines: Vec<&str> = known.lines().collect();
    lines[1] = "1";
    std::fs::write(&state, format!("{}\n", lines.join("\n"))).unwrap();
    let nowhere = "unix:///nonexistent/docker.sock";
    refused(
        server
            .copy_command(3, &["drop"])
            .env("DOCKER_HOST", nowhere),
    );
    refused(server.shared(&["release"]).env("DOCKER_HOST", nowhere));
    std::fs::write(&state, known).unwrap();
    run(&mut server.copy_command(3, &["drop"]));
}

/// A container that Docker could not remove is still there, whether or not it runs.
#[test]
fn a_release_that_leaves_a_container_fails() {
    let server = Generation::new("");
    let label = format!("fastgate.resource={}", server.id);
    run(Command::new("docker").args(["create", "--label", &label, IMAGE]));
    let bin = server.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let docker = bin.join("docker");
    let path = std::env::var("PATH").unwrap();
    let script =
        format!("#!/bin/sh\n[ \"$1\" != rm ] || exit 1\nPATH='{path}' exec docker \"$@\"\n");
    std::fs::write(&docker, script).unwrap();
    run(Command::new("chmod").arg("+x").arg(&docker));
    let broken = format!("{}:{path}", bin.display());
    refused(server.shared(&["release"]).env("PATH", broken));
    assert_ne!(server.containers(), "");
    run(&mut server.shared(&["release"]));
    assert_eq!(server.containers(), "");
}

/// A copy that will not end in time may still make its database, so its drop does not say clean.
#[test]
fn a_drop_fails_while_the_copy_it_ends_still_runs() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    // A backend that takes no signal stands for one that does not end within the time given.
    let name = format!("PGAPPNAME=copy_{}-c1", server.id);
    let mut held = Command::new("docker")
        .args([
            "exec",
            "-e",
            &name,
            &server.container(),
            "psql",
            "-XqU",
            "postgres",
        ])
        .args(["-c", "SELECT pg_sleep(30)"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let sql = format!(
        "SELECT max(pid) FROM pg_stat_activity WHERE application_name = 'copy_{}-c1' AND wait_event = 'PgSleep'",
        server.id
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let pid = loop {
        let pid = server.admin(&sql);
        if !pid.is_empty() {
            break pid;
        }
        assert!(Instant::now() < deadline, "the session never came");
    };
    let signal = |name: &str| {
        run(Command::new("docker").args([
            "exec",
            "-u",
            "postgres",
            &server.container(),
            "kill",
            name,
            &pid,
        ]));
    };
    signal("-STOP");
    let error = refused(&mut server.copy_command(1, &["drop"]));
    signal("-CONT");
    assert!(error.contains("still runs"), "{error}");
    run(&mut server.copy_command(1, &["drop"]));
    let _ = held.wait();
}
