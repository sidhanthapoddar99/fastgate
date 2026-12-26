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

/// Use the test’s fixed time when set, otherwise wait a tick after the write.
fn moment() -> (i64, i64) {
    if let Some(at) = FIXED.get() {
        return fastgate_base::fs::file::time_of(at);
    }
    sleep(Duration::from_millis(10));
    fastgate_base::fs::file::stamped_now()
}

fn record(fixture: &Fixture, wanted: &Wanted) -> Counted {
    let since = moment();
    let listed = ["package.json", "web/package.json", "pyproject.toml"].map(Path::new);
    let counted = ignored(fixture, wanted).record(|_| false, listed.into_iter());
    counted.trace(&recheck(fixture), since).expect("a record")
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
    super::later();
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
    super::later();
    let manifest = "node_modules/vite/package.json";
    let fixture = ignoring("node_modules\n");
    fixture.write(manifest, r#"{"version":"8.0.0"}"#);
    let counted = record(&fixture, &all());
    assert_eq!(moved(&fixture, &counted), None);
    sleep(Duration::from_millis(10));
    fixture.write(manifest, r#"{"version":"8.0.0"}"#);
    assert_eq!(moved(&fixture, &counted).as_deref(), Some(manifest));
}

/// A file system can give two saves in a row one time. A file that was written so shortly before
/// the look is read again, also by a plan, and once more time has passed its revision vouches.
#[test]
fn a_file_saved_right_before_the_pass_counts_by_its_content() {
    let fixture = ignoring("data\n");
    let path = "data/table";
    fixture.write(path, "one");
    just_written(&fixture.root.join(path));
    let mut counted = record(&fixture, &all());
    // The digest of its revision stands behind that of its content.
    let vouches = |counted: &Counted| {
        let row = serde_json::to_value(counted).expect("text")["files"][path].clone();
        row.as_str().expect("a row").len() == 128
    };
    assert!(!vouches(&counted), "saved a moment ago");
    let plan = Recheck::new(&fixture.root, &fixture.exclude, false);
    assert_eq!(counted.moved(&plan).0, None);
    fixture.write(path, "two");
    assert_eq!(counted.moved(&plan).0, Some(Some(path)));
    fixture.write(path, "one");
    super::later();
    let (moved, fresh) = counted.moved(&recheck(&fixture));
    assert_eq!(moved, None);
    counted = fresh.expect("its revision now");
    assert!(vouches(&counted));
    assert_eq!(counted.moved(&recheck(&fixture)), (None, None));
}

/// A pass of one part and the pass of the whole can stand over two contents of one file. Then no
/// pass counted all of what a joined record would list.
#[test]
fn two_passes_over_two_contents_make_no_record() {
    let fixture = ignoring("data\n.venv\n");
    let site = ".venv/lib/python3.13/site-packages";
    fixture.write(".venv/pyvenv.cfg", "home = /usr/bin\n");
    fixture.write(&format!("{site}/one-1.0.dist-info/RECORD"), "");
    fixture.write("data/shared", "one");
    let whole = record(&fixture, &all());
    let part = |files: &[&str]| {
        let mut part = serde_json::to_value(record(&fixture, &all())).expect("text");
        let rows = part["files"].as_object_mut().expect("rows");
        rows.retain(|path, _| files.contains(&path.as_str()));
        serde_json::from_value::<Counted>(part).expect("a list")
    };
    fixture.write("data/own", "own");
    let joined = part(&["data/own"]).beside(whole.clone()).expect("a record");
    assert!(joined.holds("data/own") && joined.holds("data/shared"));
    fixture.write("data/shared", "two");
    assert_eq!(part(&["data/shared"]).beside(whole.clone()), None);
    fixture.write(&format!("{site}/two-1.0.dist-info/RECORD"), "");
    assert_eq!(part(&["data/own"]).beside(whole), None, "other packages");
}

/// The files of one package at one version, with their texts.
type Package = fn(&str, &str) -> Vec<(String, String)>;

/// What uv, pip and Bun leave of the package `name` at `version`, below their folder.
const INSTALLS: [(&str, &str, Package); 2] = [
    (".venv", ".venv/pyvenv.cfg", |name, version| {
        let site = ".venv/lib/python3.13/site-packages";
        let list = format!("{site}/{name}-{version}.dist-info/RECORD");
        let code = format!("{site}/{name}/__init__.py");
        vec![
            (list, format!("{name}/__init__.py,,\n")),
            (code, version.into()),
        ]
    }),
    (
        "node_modules",
        "node_modules/.bun/.keep",
        |name, version| {
            let manifest = format!(r#"{{"version":"{version}"}}"#);
            let own = format!("node_modules/{name}/package.json");
            let kept = format!("node_modules/.bun/{name}@{version}/package.json");
            vec![(own, manifest.clone()), (kept, manifest)]
        },
    ),
];

/// No file of an installer speaks for these folders. A package that is new, gone or updated shows
/// by the names in them, and what a tool hides there does not.
#[test]
fn a_package_that_is_new_gone_or_updated_is_told() {
    super::later();
    for (home, first, package) in INSTALLS {
        let install = |fixture: &Fixture, name: &str, version: &str| {
            for (path, text) in package(name, version) {
                fixture.write(&path, &text);
            }
        };
        let remove = |fixture: &Fixture, name: &str, version: &str| {
            for (path, _) in package(name, version) {
                let folder = fixture.root.join(path);
                fs::remove_dir_all(folder.parent().expect("a folder")).expect("removed");
            }
        };
        let fixture = ignoring(&format!("{home}\n"));
        fixture.write(first, "home = /usr/bin\n");
        install(&fixture, "one", "1.0");
        install(&fixture, "two", "1.0");
        let counted = record(&fixture, &all());
        assert_eq!(moved(&fixture, &counted), None, "{home}");
        fixture.write(&format!("{home}/.cache/one"), "a tool's own");
        let plan = Recheck::new(&fixture.root, &fixture.exclude, false);
        let (same, fresh) = counted.moved(&plan);
        assert_eq!(same, None, "{home}: a cache");
        assert!(fresh.is_some(), "{home}: the revision of now");
        let told = |what: &str| {
            let moved = moved(&fixture, &counted).unwrap_or_default();
            assert!(
                moved.starts_with(home) && moved.ends_with('/'),
                "{home}: {what}: {moved}"
            );
        };
        install(&fixture, "three", "1.0");
        told("a new one");
        remove(&fixture, "three", "1.0");
        assert_eq!(moved(&fixture, &counted), None, "{home}: as it was");
        remove(&fixture, "two", "1.0");
        told("one is gone");
        install(&fixture, "two", "1.0");
        remove(&fixture, "one", "1.0");
        install(&fixture, "one", "2.0");
        assert!(moved(&fixture, &counted).is_some(), "{home}: updated");
    }
}

/// `uv venv` leaves an environment with no package in it.
#[test]
fn the_first_package_of_an_environment_is_told() {
    super::later();
    let (_, config, package) = INSTALLS[0];
    let site = ".venv/lib/python3.13/site-packages";
    let fixture = ignoring(".venv\n");
    fixture.write(config, "home = /usr/bin\n");
    fs::create_dir_all(fixture.root.join(site)).expect("a folder");
    let counted = record(&fixture, &all());
    assert_eq!(moved(&fixture, &counted), None);
    for (path, text) in package("one", "1.0") {
        fixture.write(&path, &text);
    }
    assert_eq!(moved(&fixture, &counted), Some(format!("{site}/")));
}

/// A checkout can pass before anything is installed there, or with an empty folder.
#[test]
fn a_package_folder_that_comes_later_is_told() {
    super::later();
    let bun = INSTALLS[1].2;
    for (home, empty) in [
        ("node_modules", false),
        ("node_modules", true),
        ("web/node_modules", false),
        ("web/node_modules", true),
        (".venv", false),
    ] {
        let fixture = ignoring("node_modules\n.venv\n");
        fixture.write("web/package.json", "{}");
        if empty {
            fs::create_dir_all(fixture.root.join(home)).expect("a folder");
        }
        let counted = record(&fixture, &all());
        assert_eq!(moved(&fixture, &counted), None, "{home}");
        if home == ".venv" {
            fixture.write(".venv/pyvenv.cfg", "home = /usr/bin\n");
        }
        for (path, text) in bun("one", "1.0") {
            fixture.write(&path.replace("node_modules", home), &text);
        }
        let told = moved(&fixture, &counted);
        assert_eq!(told, Some(format!("{home}/")), "empty: {empty}");
        let counted = record(&fixture, &all());
        assert_eq!(moved(&fixture, &counted), None, "{home}");
    }
}

/// The key reads code that a tool generated beside the packages, and Bun's own folder. It reads
/// nothing that a tool keeps there for itself.
#[test]
fn a_hidden_folder_beside_the_packages_is_told_where_the_key_reads_it() {
    super::later();
    let client = "node_modules/.pnpm/@prisma+client@6.0.0/node_modules";
    for (new, told) in [
        ("node_modules/.prisma/client/index.js", "node_modules/"),
        ("node_modules/.bun/one@1.0/package.json", "node_modules/"),
        (&format!("{client}/.prisma/client/index.js"), client),
        ("node_modules/.cache/one", ""),
        ("node_modules/.vite-temp/one", ""),
        ("node_modules/.modules.yaml", ""),
    ] {
        let fixture = ignoring("node_modules\n");
        fixture.write("node_modules/one/package.json", r#"{"version":"1.0"}"#);
        fixture.write(&format!("{client}/@prisma/client/package.json"), "{}");
        let before = ignored(&fixture, &all());
        let counted = record(&fixture, &all());
        fixture.write(new, "new");
        let after = ignored(&fixture, &all());
        let same = (before.installed(), before.files()) == (after.installed(), after.files());
        assert_eq!(same, told.is_empty(), "{new}: the key");
        let moved = moved(&fixture, &counted).unwrap_or_default();
        assert_eq!(
            moved.trim_end_matches('/'),
            told.trim_end_matches('/'),
            "{new}"
        );
    }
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
    let through = through.trace(&look, moment()).expect("a record");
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

#[cfg(unix)]
#[test]
fn a_folder_shut_to_this_user_has_not_moved_until_it_opens() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = ignoring("data\n");
    fixture.write("data/kept/version", "19");
    let kept = fixture.root.join("data/kept");
    let mode = |mode| fs::set_permissions(&kept, fs::Permissions::from_mode(mode)).expect("a mode");
    mode(0o0);
    let counted = record(&fixture, &all());
    assert_eq!(moved(&fixture, &counted), None);
    mode(0o700);
    assert_eq!(moved(&fixture, &counted).as_deref(), Some("data/kept/"));
}
