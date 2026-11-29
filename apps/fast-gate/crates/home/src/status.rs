//! What the home holds, read without creating or changing anything.
//!
//! Status reports what is wrong as findings, so a broken home can still be described; it fails only
//! when it cannot read the home at all. Only real absence counts as absent. In a home whose format
//! this build cannot use, or cannot tell, nothing format-specific is probed. The store's schema is
//! read only when that creates no file; otherwise it is reported as unknown, with the reason.

use crate::atomic::TEMP_PREFIX;
use crate::layout::{Area, Kind, VERSION_FILE};
use crate::locate::{Located, Source};
use crate::store::{MIGRATIONS, Schema};
use crate::version::{self, Version};
use fast_gate_diag::{Diagnostic, Location, Result, codes::home as code};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Status {
    pub path: PathBuf,
    pub source: Source,
    pub exists: bool,
    /// The two numbers in `VERSION`, or `None` when it is missing or unreadable.
    pub version: Option<Version>,
    /// What this build writes.
    pub this_build: Version,
    pub store: StoreInfo,
    pub entries: Vec<Entry>,
    /// What is wrong, as warnings: each names the fault and how to repair it.
    #[serde(skip)]
    pub findings: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    pub owner: &'static str,
    pub holds: &'static str,
    pub state: State,
}

/// What is at an entry's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Absent,
    Present,
    /// A file where a folder belongs, or the other way round.
    WrongKind,
    /// A link whose target does not exist.
    DanglingLink,
    /// Not looked at, because the home's format is one this build cannot use or cannot tell.
    NotChecked,
}

/// The store as status sees it.
#[derive(Debug, Serialize)]
pub struct StoreInfo {
    pub state: StoreState,
    /// The two numbers, when `state` is `ready`.
    pub schema: Option<Schema>,
    /// Why the schema is not known, when `state` is `unknown`.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StoreState {
    Absent,
    /// The file exists but no schema step has run: first use, or a migration that was cut off.
    NotSetUp,
    Ready,
    Unknown,
}

impl StoreInfo {
    fn of(state: StoreState) -> Self {
        Self {
            state,
            schema: None,
            reason: None,
        }
    }

    fn unknown(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::of(StoreState::Unknown)
        }
    }
}

/// The home at `located`, as it is on disk now.
pub fn status(located: &Located) -> Result<Status> {
    let root = &located.path;
    let exists = root_exists(root)?;
    let mut s = Status {
        path: root.clone(),
        source: located.source,
        exists,
        version: None,
        this_build: Version::OURS,
        store: StoreInfo::of(StoreState::Absent),
        entries: Vec::new(),
        findings: Vec::new(),
    };
    let usable = exists && read_version(&mut s);
    s.entries = entries(root, exists, usable)?;
    if usable {
        describe_usable(&mut s);
    } else if exists {
        s.store = StoreInfo::unknown("the home's format is one this fast-gate cannot use or tell");
    }
    Ok(s)
}

/// Each layout entry: absent in a missing home, not checked in a home of another format, else
/// what is on disk.
fn entries(root: &Path, exists: bool, usable: bool) -> Result<Vec<Entry>> {
    Area::ALL
        .iter()
        .map(|area| {
            let state = match (exists, usable) {
                (false, _) => State::Absent,
                (true, false) => State::NotChecked,
                (true, true) => probe(&area.path(root), area.kind())?,
            };
            Ok(Entry {
                name: area.name(),
                kind: area.kind(),
                owner: area.owner(),
                holds: area.holds(),
                state,
            })
        })
        .collect()
}

/// The findings and the store of a home whose format this build can use.
fn describe_usable(s: &mut Status) {
    s.findings.extend(entry_findings(s));
    if s.version.is_none() {
        s.findings.extend(unknown_state(&s.path));
    }
    s.findings.extend(open_to_others(&s.path));
    s.store = store_info(&Area::Store.path(&s.path), &s.entries, &mut s.findings);
}

/// Whether the root exists as a folder. Anything else at the root means the home cannot be read.
fn root_exists(root: &Path) -> Result<bool> {
    match probe(root, Kind::Dir)? {
        State::Present => Ok(true),
        State::Absent => Ok(false),
        state => {
            let what = if state == State::DanglingLink {
                "a link that points nowhere"
            } else {
                "not a folder"
            };
            Err(finding(
                &code::WRONG_KIND,
                root,
                format!("the home {} is {what}", root.display()),
            )
            .into())
        }
    }
}

/// Reads `VERSION` into `s`. Returns whether the home's format is one this build can use: a missing
/// `VERSION` counts, because the layout is then the first use's.
fn read_version(s: &mut Status) -> bool {
    match version::read(&s.path) {
        Ok(None) => true,
        Ok(Some(v)) => {
            s.version = Some(v);
            match version::check(&s.path, v, s.this_build) {
                Ok(()) => true,
                Err(d) => {
                    s.findings.push(as_warning(*d));
                    false
                }
            }
        }
        Err(d) => {
            s.findings.push(as_warning(*d));
            false
        }
    }
}

fn entry_findings(s: &Status) -> Vec<Diagnostic> {
    s.entries
        .iter()
        .filter_map(|e| {
            let what = match e.state {
                State::DanglingLink => "a link that points nowhere".to_owned(),
                State::WrongKind => format!("not a {}", kind_word(e.kind)),
                _ => return None,
            };
            let path = s.path.join(e.name);
            Some(finding(
                &code::WRONG_KIND,
                &path,
                format!("{} is {what}", path.display()),
            ))
        })
        .collect()
}

/// A home with no `VERSION` that holds more than a first use allows.
fn unknown_state(root: &Path) -> Option<Diagnostic> {
    let others: Vec<String> = std::fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| n != Area::Config.name() && n != VERSION_FILE && !n.starts_with(TEMP_PREFIX))
        .collect();
    (!others.is_empty()).then(|| {
        finding(
            &code::UNKNOWN_STATE,
            root,
            format!("{} holds state but no VERSION", root.display()),
        )
    })
}

#[cfg(unix)]
fn open_to_others(root: &Path) -> Option<Diagnostic> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(root).ok()?.permissions().mode();
    (mode & 0o077 != 0).then(|| {
        finding(
            &code::OPEN_TO_OTHERS,
            root,
            format!(
                "{} has mode {:o}; other users can reach it",
                root.display(),
                mode & 0o777
            ),
        )
    })
}

#[cfg(not(unix))]
fn open_to_others(_root: &Path) -> Option<Diagnostic> {
    None
}

/// The store's schema, read only when that creates no file: with no `-wal` file the store file is
/// complete and is read as unchangeable, which takes no lock and creates nothing; with both `-wal`
/// and `-shm` an ordinary read-only connection creates nothing either. A `-wal` without `-shm`
/// cannot be read without creating one, so the schema is unknown.
fn store_info(path: &Path, entries: &[Entry], findings: &mut Vec<Diagnostic>) -> StoreInfo {
    let present = entries
        .iter()
        .any(|e| e.name == Area::Store.name() && e.state == State::Present);
    if !present {
        return StoreInfo::of(StoreState::Absent);
    }
    let side = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        std::fs::symlink_metadata(PathBuf::from(p)).is_ok()
    };
    let conn = match (side("-wal"), side("-shm")) {
        (false, _) => immutable(path),
        (true, true) => Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string()),
        (true, false) => {
            return StoreInfo::unknown(
                "it has a -wal file but no -shm file, and reading it would create one",
            );
        }
    };
    let schema =
        conn.and_then(|c| crate::store::read_schema(&c, path).map_err(|d| d.cause.clone()));
    match schema {
        Ok(s) if s.written == 0 => StoreInfo::of(StoreState::NotSetUp),
        Ok(s) => {
            let known = MIGRATIONS.last().map_or(0, |m| m.version);
            if let Err(d) = crate::store::check_usable(path, s, known) {
                findings.push(as_warning(*d));
            }
            StoreInfo {
                schema: Some(s),
                ..StoreInfo::of(StoreState::Ready)
            }
        }
        Err(why) => StoreInfo::unknown(why),
    }
}

/// A read-only connection that treats the file as unchangeable: no lock, no side file.
fn immutable(path: &Path) -> std::result::Result<Connection, String> {
    let text = path.to_str().ok_or("its path is not UTF-8")?;
    let escaped = text
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(format!("file:{escaped}?immutable=1"), flags)
        .map_err(|e| e.to_string())
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Dir | Kind::PerProject => "folder",
    }
}

fn finding(c: &'static fast_gate_diag::Code, path: &Path, cause: String) -> Diagnostic {
    Diagnostic::warning(c, cause).at(Location::file(path))
}

fn as_warning(mut d: Diagnostic) -> Diagnostic {
    d.severity = fast_gate_diag::Severity::Warning;
    d
}

/// What is at `path`, compared with the kind the layout wants. A read error is an error, never
/// "absent".
fn probe(path: &Path, want: Kind) -> Result<State> {
    match std::fs::metadata(path) {
        Ok(m) => {
            let right = match want {
                Kind::File => m.is_file(),
                Kind::Dir | Kind::PerProject => m.is_dir(),
            };
            Ok(if right {
                State::Present
            } else {
                State::WrongKind
            })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(State::DanglingLink),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::Absent),
            Err(e) => Err(unreadable(path, &e)),
        },
        Err(e) => Err(unreadable(path, &e)),
    }
}

fn unreadable(path: &Path, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::HOME_IO,
            format!("{} could not be read: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Home, Store};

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
        assert_eq!(s.store.schema.map(|x| x.written), Some(1));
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
        assert_eq!(s.store.state, StoreState::Absent);
        assert_eq!(codes(&s), [code::WRONG_KIND.id]);
    }

    #[test]
    fn a_newer_home_is_reported_and_not_probed() {
        let dir = tempfile::tempdir().expect("temp");
        let l = located(dir.path().join("h"));
        std::fs::create_dir_all(&l.path).expect("mkdir");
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
        crate::atomic::create_dir(&l.path.join("runs")).expect("mkdir");
        assert_eq!(
            codes(&status(&l).expect("status")),
            [code::UNKNOWN_STATE.id]
        );
        std::fs::write(l.path.join(VERSION_FILE), "nope\n").expect("write");
        assert_eq!(
            codes(&status(&l).expect("status")),
            [code::BAD_VERSION_FILE.id]
        );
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
    }
}
