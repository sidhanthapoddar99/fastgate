//! What the live view's Updates rows ask: the newest release known, a look now, and the update.

use super::{DEVELOPMENT, by_hand, keep, look, placed, ready, source};
use crate::version::shown;
use fastgate_base::own_program::{self, Stamp};
use fastgate_base::sync::lock;
use fastgate_base::version::newer;
use fastgate_tui::updates::{InPlace, Updates};
use fastgate_update::{Checked, Manager, SELF_INSTALLS, Source, version_of};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The last look, after a new one when a day has passed and the setting allows it. A look that
/// fails is tried again after a day, and the release known before stays.
pub(crate) fn known(home: &Path) -> Updates {
    let Ok(source) = source() else {
        return Updates {
            have: shown().to_owned(),
            newer: None,
            cannot: Some(DEVELOPMENT.to_owned()),
        };
    };
    let last = Checked::read(home);
    let due = Checked::due(last.as_ref(), fastgate_base::time::now_ms());
    let mut newest = last.and_then(|checked| checked.newest);
    if due && fastgate_workspace::config::check_updates(home) {
        match look(&source, home) {
            Ok(release) => newest = Some(release.version),
            Err(_) => keep(home, newest.clone()),
        }
    }
    updates(&source, newest, SELF_INSTALLS, installed_manager())
}

/// Looks for the newest release now.
pub(crate) fn check_now(home: &Path) -> Result<Updates, String> {
    let source = source().map_err(|d| d.cause)?;
    let release = look(&source, home).map_err(|d| d.cause)?;
    Ok(updates(
        &source,
        Some(release.version),
        SELF_INSTALLS,
        installed_manager(),
    ))
}

fn installed_manager() -> Option<Manager> {
    own_program::own()
        .ok()
        .and_then(|own| Manager::of(&own.path))
}

/// Installs the newest release in the place of this program and gives the version in its place
/// then: that release, or a newer fastgate that took the place since the view started.
pub(crate) fn install_newest(home: &Path) -> Result<String, String> {
    if !SELF_INSTALLS {
        return Err("fastgate does not replace itself here".to_owned());
    }
    let install = || {
        let source = source()?;
        let placed = placed()?;
        if let Some(manager) = Manager::of(&placed.program) {
            return Err(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::cli::UPDATE_NOT_PLACED,
                manager.refusal(&placed.program),
            )
            .boxed());
        }
        let release = look(&source, home)?;
        if !newer(&release.version, &placed.have) {
            return Ok(placed.have);
        }
        let ready = || ready(home);
        fastgate_update::install(&source, &release, &placed.program, false, &ready)?;
        Ok(release.version)
    };
    let version = install().map_err(|d: Box<fastgate_diag::Diagnostic>| d.cause)?;
    match newer(&version, shown()) {
        true => Ok(version),
        false => Err(format!("fastgate {} is the newest release", shown())),
    }
}

/// Watches this program's place for another version of fastgate. Each look costs one `stat` while
/// the file there is the one asked last. A changed file is started once, to ask its version, and
/// only when two looks in a row found it the same, because it may still be written.
pub(crate) struct Watch {
    place: Option<PathBuf>,
    have: String,
    seen: Mutex<Seen>,
}

/// The file asked last, and the other version it said.
struct Seen {
    asked: Option<Stamp>,
    /// The file at the last look.
    last: Option<Stamp>,
    other: Option<String>,
    /// How many files were asked.
    files: u64,
}

impl Seen {
    /// A file keeps its number, whoever tells of it and however often.
    fn know(&mut self, file: Option<Stamp>, other: Option<String>) {
        self.files += u64::from(file != self.asked);
        self.asked = file;
        self.other = other;
    }
}

impl Watch {
    /// The place of this program as it starts, which holds this version.
    pub(crate) fn new() -> Self {
        let own = own_program::own().ok();
        // A file replaced already is asked at the first look.
        let still = own.as_ref().filter(|own| !own.replaced);
        let stamp = still.and_then(|own| own_program::stamp(&own.path).ok());
        Self::at(own.map(|own| own.path), shown(), stamp)
    }

    fn at(place: Option<PathBuf>, have: &str, stamp: Option<Stamp>) -> Self {
        Self {
            place,
            have: have.to_owned(),
            seen: Mutex::new(Seen {
                asked: stamp,
                last: stamp,
                other: None,
                files: 0,
            }),
        }
    }

    /// Another version of fastgate at this program's place now.
    pub(crate) fn other(&self) -> Option<InPlace> {
        let place = self.place.as_ref()?;
        let stamp = self.stamp();
        let mut seen = lock(&self.seen);
        let last = std::mem::replace(&mut seen.last, stamp);
        if stamp != seen.asked {
            if stamp != last {
                return None;
            }
            // The program may hang, and the screen's thread asks `still_there` meanwhile.
            drop(seen);
            let said = stamp.and_then(|_| version_of(place));
            seen = lock(&self.seen);
            seen.know(stamp, said.filter(|version| *version != self.have));
        }
        let version = seen.other.clone()?;
        Some(self.told(version, seen.files))
    }

    /// The version that the view's own install put there. The install started that program to ask
    /// it, so the next look starts nothing and tells this same file.
    pub(crate) fn installed(&self, version: String) -> InPlace {
        let stamp = self.stamp();
        let mut seen = lock(&self.seen);
        seen.last = stamp;
        seen.know(stamp, Some(version.clone()));
        self.told(version, seen.files)
    }

    /// Whether the other version told last is still there. One `stat`.
    pub(crate) fn still_there(&self) -> bool {
        let stamp = self.stamp();
        let seen = lock(&self.seen);
        seen.other.is_some() && stamp == seen.asked
    }

    fn stamp(&self) -> Option<Stamp> {
        own_program::stamp(self.place.as_ref()?).ok()
    }

    fn told(&self, version: String, file: u64) -> InPlace {
        InPlace {
            have: self.have.clone(),
            version,
            file,
        }
    }

    /// Starts the fastgate at this program's place in this process's stead, with the same
    /// arguments, folder and environment. `back` tells it where the person was, so it needs no
    /// `--last-page`, which an older version would refuse. Returns only when it could not, with
    /// why.
    pub(crate) fn restart(&self, back: &str) -> String {
        let Some(place) = &self.place else {
            return "the running program could not be found".to_owned();
        };
        let mut again = own_program::again(place, crate::commands::tui::LAST_PAGE_FLAG);
        again.env(fastgate_base::env::VIEW_ENV, back);
        let error = own_program::restart(&mut again);
        format!("{} could not start: {error}", place.display())
    }
}

/// `installs`: fastgate replaces its program itself here. Else a newer release comes with where a
/// person gets it. `manager`: an external tool manager owns the binary, so the view offers no
/// in-place install.
fn updates(
    source: &Source,
    newest: Option<String>,
    installs: bool,
    manager: Option<Manager>,
) -> Updates {
    let newer = newest.filter(|version| newer(version, shown()));
    let cannot = if let Some(manager) = manager {
        Some(manager.cannot_reason())
    } else {
        newer
            .as_ref()
            .filter(|_| !installs)
            .and_then(|version| source.by_hand(version))
            .map(|download| format!("it {}", by_hand(&download)))
    };
    Updates {
        have: shown().to_owned(),
        cannot,
        newer,
    }
}

#[cfg(all(test, unix))]
mod watch_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_system_whose_program_stays_is_told_where_to_get_a_newer_one() {
        let source = Source::of_this_process(true).expect("a release build has one");
        let told = |newest: &str, installs| updates(&source, Some(newest.into()), installs, None);
        assert_eq!(told("999.0.0", true).cannot, None);
        assert_eq!(told("0.0.1", false).cannot, None, "nothing newer to get");
        let why = told("999.0.0", false).cannot.expect("where to get it");
        assert!(why.starts_with("it does not replace itself here"), "{why}");
        assert!(why.contains("/tag/v999.0.0 download fastgate-"), "{why}");
        assert_eq!(told("999.0.0", false).newer.as_deref(), Some("999.0.0"));
    }

    #[test]
    fn a_mise_managed_copy_cannot_self_update_in_the_live_view() {
        let source = Source::of_this_process(true).expect("a release build has one");
        let shown = updates(&source, Some("999.0.0".into()), true, Some(Manager::Mise));
        let why = shown.cannot.expect("cannot update");
        assert!(why.contains("mise"), "{why}");
        assert!(why.contains("mise upgrade"), "{why}");
        assert_eq!(shown.newer.as_deref(), Some("999.0.0"));
    }
}
