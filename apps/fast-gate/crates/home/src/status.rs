//! What the home holds, read without creating or changing anything. Only real absence counts as
//! absent: an entry that cannot be read is an error, and one of the wrong kind or a link that points
//! nowhere is reported as such.

use crate::layout::{Area, Kind};
use crate::locate::{Located, Source};
use crate::store::{MIGRATIONS, Store};
use crate::version::{self, STATE_FORMAT};
use fast_gate_diag::{Diagnostic, Location, Result, codes::home as code};
use serde::Serialize;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Status {
    pub path: PathBuf,
    pub source: Source,
    pub exists: bool,
    /// The format in `VERSION`, or `None` before first use.
    pub version: Option<u32>,
    /// The newest format this build knows.
    pub known_version: u32,
    /// The store's schema version, or `None` before the store exists.
    pub store_schema: Option<u32>,
    pub entries: Vec<Entry>,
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
}

impl Status {
    /// An error for each entry that is the wrong kind or a link to nothing.
    pub fn problems(&self) -> Vec<Diagnostic> {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, State::WrongKind | State::DanglingLink))
            .map(|e| {
                let path = self.path.join(e.name);
                let what = match e.state {
                    State::DanglingLink => "a link that points nowhere".to_owned(),
                    _ => format!("not a {}", kind_word(e.kind)),
                };
                Diagnostic::error(&code::WRONG_KIND, format!("{} is {what}", path.display()))
                    .at(Location::file(path))
            })
            .collect()
    }
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Dir | Kind::PerProject => "folder",
    }
}

/// The home at `located`, as it is on disk now.
pub fn status(located: &Located) -> Result<Status> {
    let root = &located.path;
    let exists = match probe(root, Kind::Dir)? {
        State::Present => true,
        State::Absent => false,
        state => {
            let what = if state == State::DanglingLink {
                "a link that points nowhere"
            } else {
                "not a folder"
            };
            return Err(Box::new(
                Diagnostic::error(
                    &code::WRONG_KIND,
                    format!("the home {} is {what}", root.display()),
                )
                .at(Location::file(root)),
            ));
        }
    };
    let mut entries = Vec::new();
    for area in Area::ALL {
        let state = if exists {
            probe(&area.path(root), area.kind())?
        } else {
            State::Absent
        };
        entries.push(Entry {
            name: area.name(),
            kind: area.kind(),
            owner: area.owner(),
            holds: area.holds(),
            state,
        });
    }
    let version = if exists { version::read(root)? } else { None };
    let store_present = entries
        .iter()
        .any(|e| e.name == Area::Store.name() && e.state == State::Present);
    let store_schema = if store_present {
        Some(Store::open_read_only(&Area::Store.path(root), MIGRATIONS)?.schema_version()?)
    } else {
        None
    };
    Ok(Status {
        path: root.clone(),
        source: located.source,
        exists,
        version,
        known_version: STATE_FORMAT,
        store_schema,
        entries,
    })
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
    use crate::Home;

    fn located(path: PathBuf) -> Located {
        Located {
            path,
            source: Source::Variable,
        }
    }

    fn state_of<'a>(s: &'a Status, name: &str) -> &'a Entry {
        s.entries.iter().find(|e| e.name == name).expect("entry")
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
    fn an_opened_home_is_present_and_unchanged_by_status() {
        let dir = tempfile::tempdir().expect("temp");
        let l = located(dir.path().join("h"));
        Home::open(&l).expect("open");
        let before: Vec<_> = std::fs::read_dir(&l.path)
            .expect("list")
            .map(|e| e.expect("e").file_name())
            .collect();
        let s = status(&l).expect("status");
        assert_eq!(s.version, Some(STATE_FORMAT));
        assert_eq!(state_of(&s, "cache").state, State::Present);
        assert_eq!(state_of(&s, "store.sqlite").state, State::Absent);
        let after: Vec<_> = std::fs::read_dir(&l.path)
            .expect("list")
            .map(|e| e.expect("e").file_name())
            .collect();
        assert_eq!(before.len(), after.len());
    }

    #[test]
    fn a_file_where_a_folder_belongs_is_the_wrong_kind() {
        let dir = tempfile::tempdir().expect("temp");
        let l = located(dir.path().join("h"));
        std::fs::create_dir_all(&l.path).expect("mkdir");
        std::fs::write(l.path.join("cache"), "x").expect("write");
        let s = status(&l).expect("status");
        assert_eq!(state_of(&s, "cache").state, State::WrongKind);
        assert_eq!(s.problems().len(), 1);
    }

    #[test]
    fn a_home_that_is_a_file_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("h"), "x").expect("write");
        let d = status(&located(dir.path().join("h"))).expect_err("a file");
        assert_eq!(d.code.id, code::WRONG_KIND.id);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_reported() {
        let dir = tempfile::tempdir().expect("temp");
        let l = located(dir.path().join("h"));
        std::fs::create_dir_all(&l.path).expect("mkdir");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), l.path.join("runs")).expect("link");
        let s = status(&l).expect("status");
        assert_eq!(state_of(&s, "runs").state, State::DanglingLink);
        assert_eq!(s.problems()[0].code.id, code::WRONG_KIND.id);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_home_is_an_error_not_absent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let l = located(dir.path().join("h"));
        Home::open(&l).expect("open");
        std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let readable = std::fs::read_dir(&l.path).is_ok();
        let result = status(&l);
        std::fs::set_permissions(&l.path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod back");
        if readable {
            return; // Running as root: permissions do not apply, so there is nothing to test.
        }
        assert_eq!(result.expect_err("unreadable").code.id, code::HOME_IO.id);
    }
}
