//! A record holds what the key counts, as the key has it, so a later look tells each file that the
//! key would count otherwise, and only those.

use super::ignored::{all, ignored, ignoring};
use super::*;
use crate::files::ignored::{Counted, Recheck, Wanted};
#[cfg(unix)]
use fastgate_base::fs::link::symlink;

fn recheck(fixture: &Fixture) -> Recheck {
    Recheck::new(&fixture.root, &fixture.exclude, true)
}

fn record(fixture: &Fixture, wanted: &Wanted) -> Counted {
    let mut counted = ignored(fixture, wanted).record(|_| false);
    counted.trace(&recheck(fixture));
    counted
}

/// The first path that is not as recorded, with an empty name for one that is gone.
fn moved(fixture: &Fixture, counted: &Counted) -> Option<String> {
    let (moved, _) = counted.moved(&recheck(fixture));
    moved.map(|path| path.unwrap_or_default().to_owned())
}

#[cfg(unix)]
/// Every file of `names`, with its own path as its text, and one link of each kind.
fn kinds(names: &[&str]) -> Fixture {
    let fixture = ignoring("dist\n.env\nnode_modules\nempty\nfar\n");
    for name in names {
        fixture.write(name, name);
    }
    fs::create_dir(fixture.root.join("empty")).expect("a folder");
    fixture.write("far/end", "far");
    let link = |to: &str, at: &str| symlink(Path::new(to), &fixture.root.join(at)).expect("a link");
    link("../dist/a", "dist/one");
    link("one", "dist/two");
    link("../far", "dist/folder");
    fixture
}

#[cfg(unix)]
const FILES: [&str; 4] = [
    "dist/a",
    "dist/deep/b",
    "web/.env",
    "node_modules/.package-lock.json",
];

#[cfg(unix)]
#[test]
fn each_kind_of_file_is_the_same_until_the_key_counts_it_otherwise() {
    let fixture = kinds(&FILES);
    let counted = record(&fixture, &all());
    let (same, fresh) = counted.moved(&recheck(&fixture));
    assert_eq!((same, fresh), (None, None), "nothing moved: {counted:?}");
    for path in [&FILES[..], &["far/end"]].concat() {
        let counted = record(&fixture, &all());
        assert!(
            counted.holds(path) || path.starts_with("node_modules"),
            "{path}"
        );
        fixture.write(path, "other");
        assert_eq!(moved(&fixture, &counted).as_deref(), Some(path));
        let counted = record(&fixture, &all());
        fs::remove_file(fixture.root.join(path)).expect("removed");
        assert_eq!(moved(&fixture, &counted).as_deref(), Some(""), "{path}");
        fixture.write(path, path);
    }
    let counted = record(&fixture, &all());
    fs::remove_dir(fixture.root.join("empty")).expect("removed");
    assert_eq!(moved(&fixture, &counted).as_deref(), Some(""), "a folder");
}

/// What leads elsewhere counts by its text and by the file it reaches.
#[cfg(unix)]
#[test]
fn a_link_that_leads_elsewhere_is_told() {
    for (link, to) in [
        ("dist/one", "deep/b"),
        ("dist/two", "deep/b"),
        ("dist/folder", "deep"),
    ] {
        let fixture = kinds(&FILES);
        let counted = record(&fixture, &all());
        let at = fixture.root.join(link);
        fs::remove_file(&at).expect("removed");
        symlink(Path::new(to), &at).expect("a link");
        assert_eq!(moved(&fixture, &counted).as_deref(), Some(link));
    }
}

/// A build or an installer that writes the same bytes again changes nothing, and a record at the
/// new revisions spares the next look reading them.
#[cfg(unix)]
#[test]
fn a_file_written_again_with_its_content_is_the_same() {
    let fixture = kinds(&FILES);
    let counted = record(&fixture, &all());
    sleep(Duration::from_millis(10));
    for path in ["dist/a", "node_modules/.package-lock.json"] {
        fixture.write(path, path);
    }
    let (same, fresh) = counted.moved(&recheck(&fixture));
    assert_eq!(same, None, "the links to it are the same too");
    let fresh = fresh.expect("the new revisions");
    assert_ne!(fresh, counted);
    let before = hashed();
    assert_eq!(fresh.moved(&recheck(&fixture)), (None, None));
    assert_eq!(hashed(), before, "nothing was read");
}

/// Without a mark, a package counts by a part of its manifest. A new revision of that asks the key.
#[test]
fn a_manifest_written_again_is_looked_up() {
    let manifest = "node_modules/vite/package.json";
    let fixture = ignoring("node_modules\n");
    fixture.write(manifest, r#"{"version":"8.0.0"}"#);
    let counted = record(&fixture, &all());
    assert_eq!(moved(&fixture, &counted), None);
    sleep(Duration::from_millis(10));
    fixture.write(manifest, r#"{"version":"8.0.0"}"#);
    assert_eq!(moved(&fixture, &counted).as_deref(), Some(manifest));
}

/// The files of a folder that became a link are other files, whatever they hold. A link that the
/// pass itself read through stays what it was.
#[cfg(unix)]
#[test]
fn a_link_above_a_file_counts_only_where_the_pass_read_through_it() {
    let fixture = ignoring("dist\nstore\n");
    fixture.write("dist/data/a", "a");
    fixture.write("store/data/a", "a");
    let counted = record(&fixture, &all());
    let folder = fixture.root.join("dist/data");
    fs::remove_dir_all(&folder).expect("removed");
    symlink(&fixture.root.join("store/data"), &folder).expect("a link");
    let new = moved(&fixture, &counted).expect("the folder is a link now");
    assert!(new.starts_with("dist/data"), "{new}");
    let mut through = Counted::default();
    let look = recheck(&fixture);
    assert!(through.add(&look, "dist/data/a".into(), later()));
    assert_eq!(moved(&fixture, &through).as_deref(), Some("dist/data/a"));
    through.trace(&look);
    assert_eq!(moved(&fixture, &through), None);
}

/// A pass checks files beside its key too, and that nothing is where its build looked in vain.
#[test]
fn a_file_beside_the_key_is_recorded_as_it_is_now_or_not_at_all() {
    let fixture = ignoring("dist\n");
    fixture.write("dist/read", "a");
    let look = recheck(&fixture);
    let mut counted = Counted::default();
    let since = fastgate_base::fs::file::time_of(SystemTime::UNIX_EPOCH);
    assert!(!counted.add(&look, "dist/read".into(), since), "too new");
    assert_eq!(counted, Counted::default());
    for path in ["dist/read", "dist/absent"] {
        assert!(counted.add(&look, path.into(), later()));
    }
    assert_eq!(moved(&fixture, &counted), None);
    fixture.write("dist/absent", "now it is there");
    assert_eq!(moved(&fixture, &counted).as_deref(), Some("dist/absent"));
}

/// fastgate opens no credential file, also not to tell whether one changed.
#[test]
fn a_credential_file_is_told_by_its_size_and_time_alone() {
    let fixture = ignoring(".env\n");
    fixture.write(".env", "TOKEN=a");
    let counted = record(&fixture, &all());
    sleep(Duration::from_millis(10));
    fixture.write(".env", "TOKEN=a");
    let before = hashed();
    assert_eq!(moved(&fixture, &counted).as_deref(), Some(".env"));
    assert_eq!(hashed(), before, "it was opened");
}

fn later() -> (i64, i64) {
    (i64::MAX, 0)
}

fn hashed() -> u64 {
    HASHED.with(|hashed| hashed.load(std::sync::atomic::Ordering::Relaxed))
}
