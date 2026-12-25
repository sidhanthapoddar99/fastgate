//! How often the store is read, and what of it a document carries.

use super::*;

/// A finished run of target `t` in `worktree`.
fn finished(home: &std::path::Path, id: &str, worktree: &str) {
    let path = fastgate_store::Area::Store.path(home);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the store's folder");
    let mut store =
        fastgate_analytics::Store::open_at(&path, fastgate_analytics::store::MIGRATIONS)
            .expect("a store");
    store
        .batch(|tx| {
            tx.execute(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
                 VALUES (?1, 'p', 1000, ?2, 1, 0, '0')",
                (id, worktree),
            )?;
            tx.execute(
                "INSERT INTO target_run (run_id, target, status, wall_ns)
                 VALUES (?1, 't', 'passed', 4000000000)",
                [id],
            )?;
            Ok(())
        })
        .expect("a run");
}

#[test]
fn a_one_shot_document_lists_the_runs_and_a_live_one_only_what_its_pages_show() {
    let home = tempfile::tempdir().expect("temp");
    finished(home.path(), "r1", "/w");
    let document = |whole: bool| {
        let mut g = Gatherer::new(Setup {
            home: Ok(home.path().to_owned()),
            whole,
            ..setup()
        });
        g.capabilities = Some(Vec::new());
        let status = g.first();
        let read = g.store.as_ref().and_then(|s| s.read.as_ref().ok());
        let read = read.and_then(Option::as_ref).expect("the store was read");
        assert_eq!(read.worktrees, [("/w".to_owned(), "p".to_owned())]);
        assert_eq!(read.targets[0].p50_ms, 4_000, "the usual time of a run");
        status
    };
    let one_shot = document(true);
    assert_eq!(one_shot.history.read().expect("read").runs[0].id, "r1");
    let timings = one_shot.timings.read().expect("read");
    assert_eq!(timings.targets.as_ref().map(Vec::len), Some(1));
    assert!(timings.cases.read().is_some(), "without being asked");
    let analytics = one_shot.analytics.read().expect("read");
    assert_eq!(analytics.projects.as_ref().map(Vec::len), Some(1));
    let live = document(false);
    assert_eq!(live.history.why(), Some(crate::doc::HISTORY_NOT_SHOWN));
    let timings = live.timings.read().expect("read");
    assert_eq!((&timings.targets, timings.cases.is_coming()), (&None, true));
    assert_eq!(live.analytics.read().expect("read").projects, None);
}

#[test]
fn documents_share_one_read_of_the_store_until_the_next() {
    let home = tempfile::tempdir().expect("temp");
    store_with(home.path(), &[("p1", "p")]);
    let mut g = Gatherer::new(Setup {
        home: Ok(home.path().to_owned()),
        ..setup()
    });
    g.capabilities = Some(Vec::new());
    let commands = |g: &mut Gatherer| g.first().commands.read().expect("read").clone();
    let first = commands(&mut g);
    assert!(Shared::same(&first, &commands(&mut g)), "no copy");
    g.refresh_all();
    assert!(!Shared::same(&first, &commands(&mut g)), "another read");
}
