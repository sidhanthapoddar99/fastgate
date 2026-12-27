//! The conclusion from a made-up watch, with no inotify: real files, invented events.

use super::{BOUND, Bound, Concluded, View, conclude};
use crate::verdict_cache::boundary::notice::gaps_text;
use fastgate_reuse::observe::{Gap, Observed};
use std::path::{Path, PathBuf};

struct Checkout {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Checkout {
    /// A checkout whose ignored folder `dist` holds `files`, all older than the watch.
    fn new(files: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for file in files {
            let path = root.join("dist").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        Self { _dir: dir, root }
    }

    fn at(&self, file: &str) -> PathBuf {
        self.root.join("dist").join(file)
    }

    fn conclude(&self, observed: Observed, claimed: &[PathBuf], bound: Bound) -> Concluded {
        let claims = |path: &Path| claimed.iter().any(|claimed| claimed == path);
        let view = View {
            redactor: &Default::default(),
            root: &self.root,
            claims: &claims,
        };
        conclude(observed, &view, bound)
    }
}

/// A watch that began now, after every file of the checkout was written.
fn seen(stable: &[PathBuf], changed: &[PathBuf]) -> Observed {
    Observed {
        stable: stable.iter().cloned().collect(),
        changed: changed.iter().cloned().collect(),
        before: far_future(),
        ..Observed::default()
    }
}

/// A bound in time later than any file a test writes.
fn far_future() -> (i64, i64) {
    (i64::MAX / 2, 0)
}

#[test]
fn an_unchanged_opened_file_gets_a_stamp_and_one_note() {
    let checkout = Checkout::new(&["a.json", "b.json"]);
    let opened = [checkout.at("a.json"), checkout.at("b.json")];
    let done = checkout.conclude(seen(&opened, &[]), &[], BOUND);
    assert!(done.withhold.is_none(), "{done:?}");
    assert_eq!(done.stamps.len(), 2);
    let stamped = done.stamped.expect("a note");
    assert_eq!(stamped.first, Path::new("dist/a.json"));
    assert_eq!(stamped.count, 2);
}

#[test]
fn a_read_file_that_changed_withholds_this_pass_and_keeps_its_exact_path() {
    let checkout = Checkout::new(&["data/report.xml", "kept"]);
    let observed = seen(&[checkout.at("kept")], &[checkout.at("data/report.xml")]);
    let done = checkout.conclude(observed, &[], BOUND);
    let why = done.withhold.expect("no pass");
    assert!(
        why.contains("dist/data/report.xml") && why.contains("changed"),
        "{why}"
    );
    assert_eq!(done.changed, [PathBuf::from("dist/data/report.xml")]);
    assert!(done.stamps.is_empty(), "a withheld pass needs no stamp");
}

#[test]
fn a_file_a_role_claims_is_left_alone() {
    let checkout = Checkout::new(&["claimed", "own"]);
    let claimed = [checkout.at("claimed")];
    let changed = [checkout.at("claimed")];
    let done = checkout.conclude(seen(&[checkout.at("own")], &changed), &claimed, BOUND);
    assert!(done.withhold.is_none(), "{done:?}");
    assert_eq!(done.stamped.map(|s| s.count), Some(1));
    let done = checkout.conclude(seen(&claimed, &[]), &claimed, BOUND);
    assert!(done.stamped.is_none() && done.stamps.is_empty());
}

#[test]
fn a_file_fastgate_must_not_read_is_named_and_never_opened() {
    let checkout = Checkout::new(&["config/.env", "plain"]);
    let opened = [checkout.at("config/.env"), checkout.at("plain")];
    let done = checkout.conclude(seen(&opened, &[]), &[], BOUND);
    assert!(done.withhold.is_none(), "{done:?}");
    assert_eq!(done.stamps.len(), 1);
    let stamped = done.stamped.expect("a note");
    assert_eq!(stamped.private, [PathBuf::from("dist/config/.env")]);
}

#[test]
fn a_file_that_changes_while_it_is_recorded_withholds_this_pass() {
    let checkout = Checkout::new(&["late"]);
    let mut observed = seen(&[checkout.at("late")], &[]);
    observed.before = (0, 0);
    let done = checkout.conclude(observed, &[], BOUND);
    let why = done.withhold.expect("no pass");
    assert!(
        why.contains("dist/late") && why.contains("recorded"),
        "{why}"
    );
    assert!(done.stamps.is_empty());
}

#[test]
fn files_past_the_bound_are_counted_and_left_out() {
    let names: Vec<String> = (0..5).map(|n| format!("f{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let checkout = Checkout::new(&names);
    let opened: Vec<PathBuf> = names.iter().map(|name| checkout.at(name)).collect();
    let bound = Bound {
        files: 3,
        bytes: u64::MAX,
    };
    let done = checkout.conclude(seen(&opened, &[]), &[], bound);
    let stamped = done.stamped.expect("a note");
    assert_eq!((stamped.count, stamped.left_out), (3, 2));
    let bound = Bound { files: 9, bytes: 4 };
    let done = checkout.conclude(seen(&opened, &[]), &[], bound);
    let stamped = done.stamped.expect("a note");
    assert_eq!((stamped.count, stamped.left_out), (2, 3), "two bytes each");
}

#[test]
fn a_failed_watch_cannot_supply_a_pass() {
    let checkout = Checkout::new(&["a"]);
    for gap in [
        Gap::Unavailable("inotify_init1: EMFILE".into()),
        Gap::Lost("the kernel's event queue overflowed".into()),
    ] {
        let mut observed = seen(&[], &[]);
        observed.gaps.push(gap);
        assert!(checkout.conclude(observed, &[], BOUND).withhold.is_some());
    }
}

#[test]
fn partial_folder_coverage_still_warns_once() {
    let checkout = Checkout::new(&["a"]);
    let mut observed = seen(&[checkout.at("a")], &[]);
    observed.gaps = vec![
        Gap::Folder {
            folder: checkout.root.join("dist/locked"),
            why: "permission denied".into(),
        },
        Gap::DiscoveryLimit,
    ];
    let done = checkout.conclude(observed, &[], BOUND);
    assert!(done.withhold.is_none(), "{done:?}");
    assert_eq!(done.stamps.len(), 1);
    assert_eq!(done.gaps.len(), 2);
    let text = gaps_text(&done.gaps, &checkout.root, &Default::default()).expect("one warning");
    assert!(
        text.contains("dist/locked") && text.contains("1 more"),
        "{text}"
    );
    assert!(gaps_text(&[], &checkout.root, &Default::default()).is_none());
}

#[test]
fn nothing_seen_concludes_nothing() {
    let checkout = Checkout::new(&[]);
    let done = checkout.conclude(Observed::default(), &[], BOUND);
    assert!(done.withhold.is_none() && done.stamped.is_none() && done.changed.is_empty());
}

#[test]
fn protected_ignored_gap_never_shows_a_folder_or_its_error_text() {
    let root = Path::new("/repo");
    let gap = Gap::Folder {
        folder: root.join(".env.private-watch"),
        why: "failed for .env.private-watch".into(),
    };
    let text = gaps_text(&[gap], root, &Default::default()).unwrap();
    assert!(text.contains("1 protected ignored folder") && !text.contains("private-watch"));
}
