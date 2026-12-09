use super::*;
use crate::Store;
use crate::store::MIGRATIONS;
use fastgate_diag::codes::home as code;
use fastgate_store::Home;
use fastgate_store::{Area, VERSION_FILE};

fn located(path: PathBuf) -> Located {
    Located {
        path,
        source: Source::Variable,
    }
}

fn entry<'a>(s: &'a Status, name: &str) -> &'a Entry {
    s.entries.iter().find(|e| e.name == name).expect("entry")
}

fn listing(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("list")
        .map(|e| e.expect("e").file_name())
        .collect();
    names.sort();
    names
}

fn codes(s: &Status) -> Vec<&'static str> {
    s.findings.iter().map(|d| d.code.id).collect()
}

#[test]
fn a_missing_home_is_absent_and_stays_missing() {
    let dir = tempfile::tempdir().expect("temp");
    let s = status(&located(dir.path().join("h"))).expect("status");
    assert!(!s.exists);
    assert!(s.entries.iter().all(|e| e.state == State::Absent));
    assert!(!dir.path().join("h").exists());
}

#[test]
fn status_creates_nothing_and_reads_the_store_schema() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    let home = Home::open(&l).expect("open");
    let mut store = Store::open(&home).expect("store");
    store
        .batch(|tx| tx.execute("INSERT INTO meta VALUES ('k', 'v')", []))
        .expect("write");
    drop(store);
    let before = listing(home.root());
    let s = status(&l).expect("status");
    assert_eq!(listing(home.root()), before, "status changed the home");
    assert_eq!(s.store.state, StoreState::Ready);
    assert_eq!(
        s.store.schema.map(|x| x.written),
        MIGRATIONS.last().map(|m| m.version)
    );
    assert!(s.findings.is_empty(), "{:?}", s.findings);
}

#[test]
fn a_wal_without_shm_is_unknown_not_guessed() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    let home = Home::open(&l).expect("open");
    drop(Store::open(&home).expect("store"));
    let path = home.path(Area::Store);
    std::fs::write(format!("{}-wal", path.display()), b"").expect("wal");
    let before = listing(home.root());
    let s = status(&l).expect("status");
    assert_eq!(s.store.state, StoreState::Unknown);
    assert!(
        s.store
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("-shm")
    );
    assert_eq!(listing(home.root()), before);
}

#[test]
fn an_empty_store_file_is_not_set_up() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    let home = Home::open(&l).expect("open");
    std::fs::write(home.path(Area::Store), b"").expect("empty");
    assert_eq!(
        status(&l).expect("status").store.state,
        StoreState::NotSetUp
    );
}

#[test]
fn a_wrong_kind_is_a_finding_not_absent() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    Home::open(&l).expect("open");
    std::fs::create_dir(l.path.join(Area::Store.name())).expect("a folder for the store");
    let s = status(&l).expect("status");
    assert_eq!(entry(&s, Area::Store.name()).state, State::WrongKind);
    assert_eq!(
        s.store.state,
        StoreState::Unknown,
        "a folder is not an absent store"
    );
    assert!(
        s.store
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("a folder")
    );
    assert_eq!(codes(&s), [code::WRONG_KIND.id]);
}

#[test]
fn a_newer_home_is_reported_and_not_probed() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    let _ = fastgate_base::fs::atomic::create_dir(&l.path).expect("mkdir");
    std::fs::write(l.path.join(VERSION_FILE), "9 9\n").expect("write");
    let s = status(&l).expect("status");
    assert_eq!(codes(&s), [code::NEWER_HOME.id]);
    assert!(s.entries.iter().all(|e| e.state == State::NotChecked));
    assert_eq!(s.store.state, StoreState::Unknown);
}

#[test]
fn a_broken_version_and_state_without_version_are_findings() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    let _ = fastgate_base::fs::atomic::create_dir(&l.path.join("runs")).expect("mkdir");
    assert_eq!(
        codes(&status(&l).expect("status")),
        [code::UNKNOWN_STATE.id]
    );
    let s = status(&l).expect("status");
    assert_eq!(s.version_state, VersionState::Missing);
    assert!(
        s.entries.iter().all(|e| e.state == State::NotChecked),
        "state of unknown format is not probed"
    );
    assert_eq!(s.store.state, StoreState::Unknown);
    std::fs::write(l.path.join(VERSION_FILE), "nope\n").expect("write");
    let s = status(&l).expect("status");
    assert_eq!(codes(&s), [code::BAD_VERSION_FILE.id]);
    assert_eq!(
        s.version_state,
        VersionState::Unreadable,
        "malformed is not missing"
    );
}

#[cfg(unix)]
#[test]
fn the_permission_warning_does_not_depend_on_the_version() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    std::fs::create_dir(&l.path).expect("mkdir");
    std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::write(l.path.join(VERSION_FILE), "nope\n").expect("write");
    let s = status(&l).expect("status");
    assert!(
        codes(&s).contains(&code::OPEN_TO_OTHERS.id),
        "{:?}",
        codes(&s)
    );
}

#[cfg(unix)]
#[test]
fn a_root_that_cannot_be_listed_is_an_error_not_an_empty_home() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    Home::open(&l).expect("open");
    std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let listed = std::fs::read_dir(&l.path).is_ok();
    let result = status(&l);
    std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    if !listed {
        assert_eq!(result.expect_err("unlistable").code.id, code::HOME_IO.id);
    }
}

#[cfg(unix)]
#[test]
fn a_link_below_the_root_is_reported_as_a_link_and_not_followed() {
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    Home::open(&l).expect("open");
    let outside = dir.path().join("outside.sqlite");
    std::fs::write(&outside, b"").expect("write");
    std::os::unix::fs::symlink(&outside, l.path.join(Area::Store.name())).expect("link");
    let s = status(&l).expect("status");
    assert_eq!(entry(&s, Area::Store.name()).state, State::Link);
    assert_eq!(s.store.state, StoreState::Unknown);
    assert_eq!(codes(&s), [code::WRONG_KIND.id]);
}

#[cfg(unix)]
#[test]
fn a_home_others_can_read_is_a_finding() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp");
    let l = located(dir.path().join("h"));
    Home::open(&l).expect("open");
    std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(
        codes(&status(&l).expect("status")),
        [code::OPEN_TO_OTHERS.id]
    );
}

#[test]
fn a_home_that_is_a_file_cannot_be_read() {
    let dir = tempfile::tempdir().expect("temp");
    std::fs::write(dir.path().join("h"), "x").expect("write");
    let d = status(&located(dir.path().join("h"))).expect_err("a file");
    assert_eq!(d.code.id, code::WRONG_KIND.id);
    assert_eq!(
        d.severity,
        fastgate_diag::Severity::Error,
        "an error, so no FG1999 is added"
    );
}
