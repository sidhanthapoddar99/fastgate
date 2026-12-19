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
    db.server.max_connections = 10;
    db.before_rename = Some(Hook {
        expand: Expansion::Copy,
        command: vec!["false".into()],
        cases: vec!["refused".into()],
    });
    let lease = common::admit(&db_dir(), root);
    let open = || {
        Target::open(
            &db_dir(),
            &db,
            (&lease, common::maintain_borrower),
            Default::default(),
            Instant::now(),
            drop,
        )
    };
    let first = open().unwrap();
    let second = open().unwrap();
    // A failed hook must return the only available case reservation.
    let error = first.copy("refused").unwrap_err();
    assert_eq!(error.code.id, fastgate_diag::codes::db::HOOK_FAILED.id);
    for target in [&first, &second] {
        let (name, _) = target.copy(HELPER).unwrap();
        target.drop(&name).unwrap();
    }
    let third = open().expect_err("one case must still fit");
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

pub(super) fn an_independent_case_can_use_its_share_of_connections(root: &Path) {
    let (_, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let target = fastgate_db::Target::open(
        &db_dir(),
        &db,
        (&lease, common::maintain_borrower),
        Default::default(),
        until,
        drop,
    )
    .unwrap();
    let (name, bound) = target.copy(HELPER).unwrap();
    let clients: Vec<_> = (0..17)
        .map(|_| connect(&bound.set["DATABASE_URL"]))
        .collect();
    drop(clients);
    target.drop(&name).unwrap();
    assert!(target.close().is_empty());
}
