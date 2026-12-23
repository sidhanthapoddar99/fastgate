//! Setup rollback and connection admission on disposable PostgreSQL servers.
use super::*;
use fastgate_db::{Target, spec::Expansion};
use std::time::Instant;

pub(super) fn failed_setup_returns_every_copy(root: &Path) {
    for phase in ["before-rename", "rename", "after-copy"] {
        let (marks, mut db) = scenario(root);
        let mut hook = Hook {
            expand: Expansion::Schema,
            command: vec!["false".into()],
            cases: vec![],
        };
        if phase == "rename" {
            std::fs::write(marks.join("collide"), "").unwrap();
            hook.command = common::helper_command(HELPER);
            hook.expand = Expansion::Copy;
        }
        if phase == "after-copy" {
            db.after_copy = Some(hook);
        } else {
            db.before_rename = Some(hook);
        }
        let session = common::open(&db_dir(), &db).unwrap();
        let error = handout::copy(&session.opened.run_file, Some(HELPER)).unwrap_err();
        if phase == "rename" {
            assert!(
                error.cause.contains("rename the reserved schemas"),
                "{error:?}"
            );
        }
        let closed = session.close();
        assert!(closed.failures.is_empty(), "{closed:?}");
        assert!(closed.cleaned.is_empty(), "{phase} left copies for close");
        assert!(std::fs::read_dir(marks).unwrap().any(|f| {
            f.unwrap()
                .path()
                .extension()
                .is_some_and(|e| e == "dropped")
        }));
    }
}

pub(super) fn registered_targets_share_small_servers(root: &Path) {
    let (_, mut db) = scenario(root);
    // A pool of 6 beside the five connections of the broker and its watcher.
    db.server.max_connections = 11;
    let lease = common::admit(&db_dir(), root);
    let too_large = open_target(&db, &lease, Instant::now()).expect_err("16 do not fit in 6");
    assert_eq!(
        too_large.code.id,
        fastgate_diag::codes::db::CASE_CONNECTIONS.id
    );
    assert!(too_large.cause.contains("room for 4"), "{too_large:?}");
    db.connections_per_case = 3;
    db.before_rename = Some(Hook {
        expand: Expansion::Copy,
        command: vec!["false".into()],
        cases: vec!["refused".into()],
    });
    // The first two get time to build the template; the third must find no room at once.
    let open = |wait: u64| open_target(&db, &lease, Instant::now() + Duration::from_secs(wait));
    let first = open(60).unwrap();
    let second = open(60).unwrap();
    // A failed hook must return the only available case reservation.
    let error = first.copy("refused").unwrap_err();
    assert_eq!(error.code.id, fastgate_diag::codes::db::HOOK_FAILED.id);
    for target in [&first, &second] {
        let (name, _) = target.copy(HELPER).unwrap();
        target.drop(&name).unwrap();
    }
    let third = open(0).expect_err("one case must still fit");
    assert_eq!(third.code.id, fastgate_diag::codes::db::SERVER_FULL.id);
    assert!(first.close().is_empty());
    assert!(second.close().is_empty());
}

pub(super) fn a_copy_registers_each_name_before_it_exists(root: &Path) {
    let (marks, mut db) = scenario(root);
    db.schemas.push("test_other".into());
    db.before_rename = Some(Hook {
        expand: Default::default(),
        command: common::helper_command(HELPER),
        cases: vec![],
    });
    let session = common::open(&db_dir(), &db).unwrap();
    let run = &session.opened.run_file;
    let copy = handout::copy(run, Some(HELPER)).unwrap();
    let planned = std::fs::read_to_string(marks.join("planned")).unwrap();
    assert_eq!(planned.split_whitespace().count(), 2);
    let mut conn = connect(&copy.urls[0]);
    for name in planned.split_whitespace() {
        conn.execute(&format!("SELECT * FROM {name}.items"))
            .unwrap();
    }
    drop(conn);
    handout::drop(run, &copy.name).unwrap();
    assert!(session.close().failures.is_empty());
}

fn open_target(
    db: &Database,
    lease: &fastgate_queue::Lease,
    until: Instant,
) -> fastgate_diag::Result<Target> {
    let share = (
        lease,
        common::maintain_borrower as fastgate_db::BorrowerMaintenance,
    );
    Target::open(&db_dir(), db, share, Default::default(), until, drop)
}

/// Whether `error` is the server's refusal of a role at its connection limit.
fn refused_for_its_role(error: &fastgate_db::wire::PgError) -> bool {
    matches!(error, fastgate_db::wire::PgError::Server { code, message }
        if code == "53300" && message.contains("too many connections for role"))
}

/// A case gets the connections its database declares, and no more, whatever the width of its run:
/// the same case passes or fails alike on a machine of one thread and one of many.
pub(super) fn a_case_gets_its_declared_connections_at_every_width(root: &Path) {
    let (_, mut db) = scenario(root);
    db.connections_per_case = 20;
    for threads in [1, 8] {
        let lease = common::admit_width(&db_dir(), root, threads);
        assert_eq!(lease.threads(), threads);
        let until = Instant::now() + Duration::from_secs(60);
        let target = open_target(&db, &lease, until).unwrap();
        let (name, bound) = target.copy(HELPER).unwrap();
        let url = &bound.set["DATABASE_URL"];
        let held: Vec<_> = (0..20).map(|_| connect(url)).collect();
        let refused = common::try_connect(url).err();
        assert!(
            refused.as_ref().is_some_and(refused_for_its_role),
            "{threads} threads: the 21st connection gave {refused:?}"
        );
        drop(held);
        target.drop(&name).unwrap();
        assert!(target.close().is_empty());
    }
}

/// A server with room for one case of the declared size runs one at a time: the second case waits
/// for the first to end, then gets every connection the database declares, never fewer.
pub(super) fn a_short_server_runs_fewer_cases_at_once(root: &Path) {
    let (_, mut db) = scenario(root);
    db.connections_per_case = 30;
    let lease = common::admit(&db_dir(), root);
    let until = Instant::now() + Duration::from_secs(60);
    let target = open_target(&db, &lease, until).unwrap();
    let (first, _) = target.copy(HELPER).unwrap();
    let target = &target;
    std::thread::scope(|scope| {
        let (sent, second) = std::sync::mpsc::channel();
        scope.spawn(move || sent.send(target.copy(HELPER)).unwrap());
        let early = second.recv_timeout(Duration::from_millis(500));
        assert!(early.is_err(), "the second case started beside the first");
        target.drop(&first).unwrap();
        let (name, bound) = second
            .recv_timeout(Duration::from_secs(30))
            .expect("the second case starts once the first ended")
            .unwrap();
        let held: Vec<_> = (0..30)
            .map(|_| connect(&bound.set["DATABASE_URL"]))
            .collect();
        drop(held);
        target.drop(&name).unwrap();
    });
    assert!(target.close().is_empty());
}

/// A template build's connections count as one case's room. Two targets share a server with room
/// for one case of three beside their registrations. While the second target's build holds three
/// connections, the first target's case waits; once the build ends, the case gets all three, which
/// it could not when the build's connections went uncounted.
pub(super) fn a_template_build_holds_one_cases_room(root: &Path) {
    let (marks, mut first) = scenario(root);
    first.server.max_connections = 11;
    first.connections_per_case = 3;
    let mut second = first.clone();
    second
        .build_env
        .insert("FG_HELPER".into(), "build-pool".into());
    second
        .build_env
        .insert("FG_MARKS".into(), marks.display().to_string());
    let lease = common::admit(&db_dir(), root);
    let until = Instant::now() + Duration::from_secs(120);
    let opened_first = open_target(&first, &lease, until).unwrap();
    let first = &opened_first;
    let building = marks.join("building");
    std::thread::scope(|scope| {
        let (opened, second_open) = std::sync::mpsc::channel();
        let second = &second;
        let lease = &lease;
        scope.spawn(move || opened.send(open_target(second, lease, until)).unwrap());
        wait_until(
            || building.exists().then_some(()),
            || "the second target's build did not open its connections".into(),
        );
        let (sent, case) = std::sync::mpsc::channel();
        scope.spawn(move || sent.send(first.copy(HELPER)).unwrap());
        let early = case.recv_timeout(Duration::from_millis(500));
        assert!(
            early.is_err(),
            "a case started beside the build's connections"
        );
        std::fs::write(marks.join("release"), "").unwrap();
        let second = second_open.recv().unwrap().expect("the build ends");
        let (name, bound) = case
            .recv_timeout(Duration::from_secs(60))
            .expect("the case starts once the build ended")
            .unwrap();
        let held: Vec<_> = (0..3)
            .map(|_| connect(&bound.set["DATABASE_URL"]))
            .collect();
        drop(held);
        first.drop(&name).unwrap();
        assert!(second.close().is_empty());
    });
    assert!(opened_first.close().is_empty());
}

/// A target that waits for room to build its template lets the build's turn go while it waits, so
/// a sized session that holds the room it lacks can take the turn, build, and end. Eight connections
/// are left beside the broker's five. A target and its case take three, the waiting target's hold
/// one, and the sized session the last four: a room of two and the holds of its two processes. So
/// the waiting target finds no room for its build's five until the others end.
pub(super) fn a_target_waiting_for_room_lets_the_build_turn_go(root: &Path) {
    let (_marks, mut waiting) = scenario(root);
    waiting.server.max_connections = 13;
    waiting.connections_per_case = 4;
    waiting.build_env.insert("FG_TURN".into(), "waiting".into());
    let mut busy = waiting.clone();
    busy.connections_per_case = 1;
    busy.build_env.insert("FG_TURN".into(), "busy".into());
    let lease = common::admit(&db_dir(), root);
    let until = Instant::now() + Duration::from_secs(120);
    let busy = open_target(&busy, &lease, until).unwrap();
    let (case, _) = busy.copy(HELPER).unwrap();
    let (port, dir) = fastgate_db::test_fixture::server_of(&busy);
    let password = fastgate_db::server::read_password(&dir).unwrap();
    let management = format!(
        "postgresql://fastgate:{password}@127.0.0.1:{port}/{}",
        ident::MANAGEMENT_DB
    );
    let registrations = || {
        let rows = common::connect_as_project(&management)
            .query("SELECT count(*) FROM fastgate_runs")
            .unwrap();
        rows[0][0].as_deref().unwrap().parse::<u32>().unwrap()
    };
    std::thread::scope(|scope| {
        let (opened, waited) = std::sync::mpsc::channel();
        let (waiting, lease) = (&waiting, &lease);
        let deadline = Instant::now() + Duration::from_secs(60);
        scope.spawn(move || opened.send(open_target(waiting, lease, deadline)).unwrap());
        wait_until(
            || (registrations() == 2).then_some(()),
            || "the waiting target did not register".into(),
        );
        let (sent, session) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let sized = fastgate_db::SessionOptions {
                capacity: Some(fastgate_db::Capacity {
                    test_threads: 1,
                    connections_per_case: 1,
                }),
                ..Default::default()
            };
            sent.send(common::open_with(&db_dir(), waiting, &sized))
                .unwrap()
        });
        let sized = session
            .recv_timeout(Duration::from_secs(30))
            .expect("the sized session took the build's turn and built the template")
            .unwrap();
        assert!(sized.close().failures.is_empty());
        busy.drop(&case).unwrap();
        let waiting = waited
            .recv_timeout(Duration::from_secs(50))
            .expect("the waiting target finds room once the others ended")
            .expect("the waiting target finds the template built");
        assert!(waiting.close().is_empty());
    });
    assert!(busy.close().is_empty());
}
