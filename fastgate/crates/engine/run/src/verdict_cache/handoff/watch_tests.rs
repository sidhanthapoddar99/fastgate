use super::*;
use crate::language::Languages;
use crate::verdict_cache::tests::{committed_checkout, drawn_run, passing_report, scope};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_reuse::observe::{Observer, Watched};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::load::{Find, LoadOptions, load};
use fastgate_workspace::config::test_project;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn ignored_project() -> (TempDir, fastgate_workspace::config::Loaded, Home, ProjectId) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("repo");
    for (path, text) in [
        (".gitignore", "/a/dist/\n/b/dist/\n"),
        ("a/src.txt", "a\n"),
        ("b/src.txt", "b\n"),
        ("a/dist/in.txt", "in-a\n"),
        ("b/dist/in.txt", "in-b\n"),
    ] {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }
    let boundary = |name: &str| {
        format!(
            "paths: ['{name}/**']\ncustom:\n  unit:\n    type: test\n    run: ['true']\n    \
             reads: []\n"
        )
    };
    test_project::write(
        &root,
        &[
            ("boundaries/a.yaml", &boundary("a")),
            ("boundaries/b.yaml", &boundary("b")),
        ],
    );
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let home = Home::fixture(dir.path().join("home"));
    let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
    (dir, loaded, home, project)
}

fn settle_past(path: &Path) {
    let meta = fs::symlink_metadata(path).unwrap();
    let Some(ctime) = fastgate_base::fs::file::changed(&meta) else {
        return;
    };
    while fastgate_base::fs::file::stamped_now() <= ctime {
        std::thread::yield_now();
    }
}

#[test]
fn watch_listing_exports_widest_plan_and_worker_uses_it_without_relisting() {
    let (dir, loaded, home, project) = ignored_project();
    let a_dist = fs::canonicalize(loaded.root.join("a/dist")).unwrap();
    let b_dist = fs::canonicalize(loaded.root.join("b/dist")).unwrap();
    settle_past(&a_dist);
    settle_past(&b_dist);

    let langs = Languages::new();
    let coord_dir = Folder::claim(&dir.path().join("coord")).unwrap();
    let mut coord = drawn_run(scope(&loaded, (&home, &project), &coord_dir, &langs));
    let env = crate::verdict_cache::test_path::host_env();
    let asked = vec![
        ("a.unit".to_owned(), env.clone()),
        ("b.unit".to_owned(), env),
    ];
    let _ = coord.decide_all(&asked);

    // No recipient: no listing work is done.
    assert!(coord.watch_listing_for(|_| false).is_none());

    let listing = coord.watch_listing_for(|_| true);
    if !fastgate_reuse::observe::AVAILABLE {
        assert!(listing.is_none());
        return;
    }
    let listing = listing.expect("listing exported on Linux");
    let bytes = listing.to_bytes().expect("encoded");
    assert!(WatchListing::from_bytes(&bytes[..bytes.len() - 1]).is_none());
    let handed = Handed::write(tempfile::NamedTempFile::new().unwrap(), &bytes).unwrap();

    // Worker lazily reads the sealed listing in target_starts and skips read_dir on a/dist.
    let worker_dir = Folder::claim(&dir.path().join("worker")).unwrap();
    let mut worker = drawn_run(scope(&loaded, (&home, &project), &worker_dir, &langs));
    worker.with_watch_listing_file(handed.seal.clone());
    let _ = worker.decide_all(&asked[..1]);
    let outside = Observer::arm(Watched {
        roots: std::slice::from_ref(&a_dist),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    });
    worker.target_starts("a.unit");
    worker.target_ends("a.unit");
    let seen = outside.finish();
    assert!(
        seen.listed.is_empty(),
        "worker re-listed a/dist instead of using handed listing: {:?}",
        seen.listed
    );
    assert!(seen.gaps.is_empty(), "{:?}", seen.gaps);
}

#[test]
fn reused_pass_never_reads_watch_listing_and_planned_loads_once() {
    if !fastgate_reuse::observe::AVAILABLE {
        return;
    }
    let (dir, loaded, home, project) = ignored_project();
    let a_dist = fs::canonicalize(loaded.root.join("a/dist")).unwrap();
    let b_dist = fs::canonicalize(loaded.root.join("b/dist")).unwrap();
    settle_past(&a_dist);
    settle_past(&b_dist);

    let langs = Languages::new();
    let env = crate::verdict_cache::test_path::host_env();
    let asked = vec![
        ("a.unit".to_owned(), env.clone()),
        ("b.unit".to_owned(), env),
    ];

    // Seed a stored pass for a.unit and export a sealed listing for both targets.
    let coord_dir = Folder::claim(&dir.path().join("coord")).unwrap();
    let mut coord = drawn_run(scope(&loaded, (&home, &project), &coord_dir, &langs));
    let _ = coord.decide_all(&asked);
    let bytes = coord
        .watch_listing_for(|_| true)
        .expect("listing")
        .to_bytes()
        .expect("encoded");
    let handed = Handed::write(tempfile::NamedTempFile::new().unwrap(), &bytes).unwrap();
    coord.mark("a.unit", crate::verdict_cache::Mark::Start);
    let finished = coord.finish(&passing_report(&["a.unit"]), Ok(()));
    assert!(
        finished.notes["a.unit"]
            .why
            .contains("a verified pass was stored"),
        "{:?}",
        finished.notes["a.unit"]
    );

    // Reused target has no Planned watch: target_starts leaves WatchListingSource::Pending.
    let reused_dir = Folder::claim(&dir.path().join("reused")).unwrap();
    let mut reused = drawn_run(scope(&loaded, (&home, &project), &reused_dir, &langs));
    reused.with_watch_listing_file(handed.seal.clone());
    let decided = reused.decide_all(&asked[..1]);
    assert!(decided.reused.contains_key("a.unit"));
    reused.target_starts("a.unit");
    assert!(matches!(
        reused.watch_listing,
        WatchListingSource::Pending(_)
    ));

    // Planned watch transitions to Loaded on first start; second start reuses it without reading.
    fs::write(loaded.root.join("a/src.txt"), "edited\n").unwrap();
    let fresh_dir = Folder::claim(&dir.path().join("fresh")).unwrap();
    let mut fresh = drawn_run(scope(&loaded, (&home, &project), &fresh_dir, &langs));
    fresh.with_watch_listing_file(handed.seal.clone());
    let fresh_decided = fresh.decide_all(&asked);
    assert!(fresh_decided.reused.is_empty());
    assert!(matches!(
        fresh.watch_listing,
        WatchListingSource::Pending(_)
    ));
    fresh.target_starts("a.unit");
    assert!(matches!(
        fresh.watch_listing,
        WatchListingSource::Loaded(Some(_))
    ));
    fresh.target_ends("a.unit");
    // Remove the temp file so any second read would fail and fall back to read_dir.
    drop(handed);
    let outside = Observer::arm(Watched {
        roots: std::slice::from_ref(&b_dist),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    });
    fresh.target_starts("b.unit");
    fresh.target_ends("b.unit");
    assert!(matches!(
        fresh.watch_listing,
        WatchListingSource::Loaded(Some(_))
    ));
    let seen = outside.finish();
    assert!(
        seen.listed.is_empty(),
        "second start re-read or re-listed b/dist: {:?}",
        seen.listed
    );
}
