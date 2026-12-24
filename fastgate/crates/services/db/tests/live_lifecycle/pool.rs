//! A run's pool of ready copies, on one server with two shards that keeps prepared transactions.
//! The test starts the pool's worker as the session's command does, and each case runs under a
//! wrapper of its own.
use super::*;
use fastgate_db::test_fixture::fill_pool;
use fastgate_db::{Capacity, RunFile, Session, SessionOptions, lease, lease::Lease, wire};

/// A database without hooks on the server of these scenarios.
fn plain(root: &Path) -> (PathBuf, Database) {
    let (marks, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    db.server.shards = 2;
    db.server.settings = vec!["max_prepared_transactions=2".into()];
    (marks, db)
}

/// A run of two cases at once with `depth` ready copies.
fn pooled(db: &Database, depth: u32) -> Session {
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 4,
        }),
        pool_copies: depth,
        ..Default::default()
    };
    common::open_with(&db_dir(), db, &options).expect("a pooled session")
}

/// The leases of the run's pool in `state`, once there are `count`.
fn in_state(run: &RunFile, state: &str, count: usize) -> Vec<Lease> {
    wait_until(
        || {
            let paths = lease::list(&run.cases_dir).unwrap();
            let found: Vec<_> = (paths.iter())
                .filter(|path| state_of(path).as_deref() == Some(state))
                .filter_map(|path| Lease::read(path).ok())
                .collect();
            (found.len() == count).then_some(found)
        },
        || format!("the pool never had {count} copies that are {state}"),
    )
}

fn state_of(path: &Path) -> Option<String> {
    let text = std::fs::read(path).ok()?;
    let lease: serde_json::Value = serde_json::from_slice(&text).ok()?;
    lease["pool"].as_str().map(str::to_owned)
}

fn present(run: &RunFile, copy: &Lease) -> bool {
    let name = wire::literal(&copy.name);
    let ask = format!(
        "SELECT FROM pg_database WHERE datname = {name}
         UNION ALL SELECT FROM pg_roles WHERE rolname = {name}"
    );
    !(run.management(copy.shard).unwrap().query(&ask).unwrap()).is_empty()
}

/// Takes the broker's marker off a ready copy, so nothing proves any more whose it is.
fn unmark(run: &RunFile, copy: &Lease) {
    let name = wire::ident(&copy.name);
    (run.management(copy.shard).unwrap())
        .execute(&format!("COMMENT ON DATABASE {name} IS NULL"))
        .unwrap();
}

/// Runs `script` as the case `name`.
fn case(session: &Session, name: &str, script: &str) -> Result<common::Wrapped, common::WrapError> {
    let args = ["-c", script, "sh", "--exact", name].map(OsString::from);
    common::wrap(&session.opened.run_file, &"sh".into(), &args)
}

pub(super) fn a_ready_copy_on_either_shard_serves_the_next_case(root: &Path) {
    let (_marks, db) = plain(root);
    let session = pooled(&db, 1);
    let close = fill_pool(&session.file);
    let (mut used, mut shards) = (Vec::new(), std::collections::BTreeSet::new());
    while shards.len() < 2 {
        assert!(
            used.len() < 64,
            "no ready copy came on the shards beside {shards:?}"
        );
        let ready = in_state(&session.file, "ready", 1).remove(0);
        let ended = case(&session, "any", "true").expect("the case ran");
        assert_eq!(ended.record.copy, ready.name, "the ready copy was left out");
        assert!(!used.contains(&ready.name), "a used copy came back");
        used.push(ready.name);
        shards.insert(ready.shard);
    }
    close().expect("the pool ends");
    assert!(session.close().failures.is_empty());
}

/// The case never sees a copy whose marker went before it was borrowed, and nothing drops it.
pub(super) fn a_copy_without_its_marker_never_reaches_a_case(root: &Path) {
    let (marks, db) = plain(root);
    let session = pooled(&db, 1);
    let close = fill_pool(&session.file);
    let ready = in_state(&session.file, "ready", 1).remove(0);
    unmark(&session.file, &ready);
    let ran = marks.join("ran");
    let refused = case(&session, "any", &format!("touch '{}'", ran.display()));
    let refused = refused.expect_err("nothing proves whose the copy is");
    assert!(!ran.exists(), "the case ran: {refused:?}");
    assert!(present(&session.file, &ready), "the copy was dropped");
    let _ = close();
    assert_eq!(session.close().failures.len(), 1);
}

/// The leases are in the order of their names, so the one that is refused comes first.
pub(super) fn a_refused_drop_leaves_the_pools_other_copy_to_go(root: &Path) {
    let (_marks, db) = plain(root);
    let session = pooled(&db, 2);
    let run = &session.file;
    let close = fill_pool(run);
    let ready = in_state(run, "ready", 2);
    unmark(run, &ready[0]);
    let path = Lease::path(&run.cases_dir, &ready[0].name);
    let text = std::fs::read_to_string(&path).unwrap();
    let retiring = text.replace("\"ready\"", "\"retiring\"");
    let _ = fastgate_base::fs::atomic::write(&path, retiring.as_bytes()).unwrap();
    let error = close().expect_err("the copy could not be dropped");
    assert!(
        error
            .to_string()
            .contains("lacks the copy ownership marker"),
        "{error}"
    );
    assert!(present(run, &ready[0]));
    assert!(!present(run, &ready[1]), "the other copy stayed");
    assert!(!Lease::path(&run.cases_dir, &ready[1].name).exists());
    assert_eq!(session.close().failures.len(), 1);
}

/// While one used copy is being dropped, the budget of a pool of one is spent, so the next case
/// drops its copy itself before it ends.
pub(super) fn a_full_retirement_budget_drops_the_next_copy_at_once(root: &Path) {
    let (marks, mut db) = plain(root);
    let script = "touch \"$FG_MARKS/entered\"; \
                  until [ -e \"$FG_MARKS/release\" ]; do sleep .025; done";
    db.before_drop = Some(Hook {
        expand: Default::default(),
        command: ["sh", "-c", script].map(str::to_owned).to_vec(),
        cases: vec!["hold".into()],
    });
    let session = pooled(&db, 1);
    let run = &session.file;
    let close = fill_pool(run);
    let first = in_state(run, "ready", 1).remove(0);
    std::thread::scope(|scope| {
        let held = scope.spawn(|| case(&session, "hold", "true").expect("the first case ran"));
        common::wait_for(&marks.join("entered"));
        let next = case(&session, "follow", "true").expect("the next case ran");
        let left = Lease::path(&run.cases_dir, &next.record.copy).exists();
        let retiring = in_state(run, "retiring", 1);
        std::fs::write(marks.join("release"), "").unwrap();
        assert_eq!(retiring[0].name, first.name, "the first copy still goes");
        assert!(!next.record.drop_deferred, "{next:?}");
        assert!(!left, "the next copy was left to the pool");
        assert!(held.join().unwrap().record.drop_deferred);
    });
    close().expect("the pool ends");
    assert!(session.close().failures.is_empty());
}

/// What a case prepared keeps its locks and no forced drop ends it. It is rolled back while the
/// copy still takes connections: before its before-drop hook, which would wait on the locks, and
/// before a pooled copy is fenced. What another database holds is left as it is.
pub(super) fn what_a_case_prepared_is_rolled_back_before_its_copy_goes(root: &Path) {
    for (depth, hook) in [(0, true), (0, false), (1, true), (1, false)] {
        let row = format!("a pool of {depth}, a hook: {hook}");
        let (marks, mut db) = plain(root);
        db.before_drop = hook.then(|| Hook {
            expand: Default::default(),
            command: common::helper_command(HELPER),
            cases: Vec::new(),
        });
        let session = pooled(&db, depth);
        let run = &session.file;
        let close = (depth > 0).then(|| fill_pool(run));
        let mut others: Vec<_> = (0..2).map(|shard| run.management(shard).unwrap()).collect();
        let prepare = "BEGIN; CREATE TABLE unrelated (); PREPARE TRANSACTION 'fg_unrelated'";
        for other in &mut others {
            other.execute(prepare).unwrap();
        }
        if depth > 0 {
            in_state(run, "ready", 1);
        }
        std::fs::write(marks.join("prepare"), "").unwrap();
        let ended = common::wrap(&session.opened.run_file, &me().into(), &helper_args(HELPER));
        let ended = ended.expect("the case ran");
        assert_eq!(ended.record.status, "passed", "{row}: {ended:?}");
        assert_eq!(ended.record.cleanup, None, "{row}");
        assert_eq!(ended.record.drop_deferred, depth > 0, "{row}");
        assert_eq!(marks.join("hooked").exists(), hook, "{row}");
        let lease = Lease::path(&run.cases_dir, &ended.record.copy);
        wait_until(
            || (!lease.exists()).then_some(()),
            || format!("{row}: the copy never went"),
        );
        for other in &mut others {
            let kept = other.query("SELECT gid FROM pg_prepared_xacts").unwrap();
            assert_eq!(kept, [[Some("fg_unrelated".to_owned())]], "{row}");
            other.execute("ROLLBACK PREPARED 'fg_unrelated'").unwrap();
        }
        close
            .map_or(Ok(()), |close| close())
            .expect("the pool ends");
        assert!(session.close().failures.is_empty(), "{row}");
    }
}

/// The case leaves a row locked by a transaction it prepared.
pub(super) fn leave_prepared(url: &str) {
    let mut copy = connect(url);
    copy.execute(
        "CREATE SCHEMA held; CREATE TABLE held.seeded (n int); INSERT INTO held.seeded VALUES (1)",
    )
    .unwrap();
    copy.execute("BEGIN; UPDATE held.seeded SET n = 3; PREPARE TRANSACTION 'fg_by_case'")
        .unwrap();
}

/// The before-drop hook changes that row, and then leaves a prepared transaction of its own, which
/// the drop must end.
pub(super) fn change_the_held_row(marks: &Path, url: &str) {
    let mut copy = connect(url);
    copy.execute("SET lock_timeout = '10s'; UPDATE held.seeded SET n = 2")
        .expect("nothing holds the row");
    copy.execute("BEGIN; UPDATE held.seeded SET n = 4; PREPARE TRANSACTION 'fg_by_hook'")
        .unwrap();
    std::fs::write(marks.join("hooked"), "").unwrap();
}
