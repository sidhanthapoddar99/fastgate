//! What the live view's Updates rows ask: the newest release known, a look now, and the update.

use super::{DEVELOPMENT, by_hand, keep, look, placed, ready, source};
use crate::version::shown;
use fastgate_base::own_program::{self, Stamp};
use fastgate_tui::updates::Updates;
use fastgate_update::{Checked, SELF_INSTALLS, Source, newer, version_of};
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
    updates(&source, newest, SELF_INSTALLS)
}

/// Looks for the newest release now.
pub(crate) fn check_now(home: &Path) -> Result<Updates, String> {
    let source = source().map_err(|d| d.cause)?;
    let release = look(&source, home).map_err(|d| d.cause)?;
    Ok(updates(&source, Some(release.version), SELF_INSTALLS))
}

/// Installs the newest release in the place of this program and gives the version in its place
/// then: that release, or a newer fastgate that took the place since the view started.
pub(crate) fn install_newest(home: &Path) -> Result<String, String> {
    if !SELF_INSTALLS {
        return Err("fastgate does not replace itself on Windows yet".to_owned());
    }
    let install = || {
        let source = source()?;
        let placed = placed()?;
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

/// Starts the fastgate at this program's place in this process's stead, with the same arguments,
/// folder and environment, once it proves to be a fastgate newer than this one. Returns only when
/// it could not, with why.
pub(crate) fn restart() -> String {
    let own = match own_program::own() {
        Ok(own) => own,
        Err(e) => return format!("the running program could not be found: {e}"),
    };
    let place = own.path.display();
    match version_of(&own.path) {
        Some(version) if newer(&version, shown()) => {}
        Some(version) => return format!("the fastgate at {place} is {version}, not newer"),
        None => return format!("no fastgate that starts is at {place}"),
    }
    let error = own_program::restart(&mut own_program::again(&own.path));
    format!("{place} could not start: {error}")
}

/// Watches this program's place for a newer fastgate. Each look costs one `stat` while the file
/// there is the one seen last; only a changed file is started, to ask its version.
pub(crate) struct Watch {
    place: Option<PathBuf>,
    have: String,
    seen: Mutex<Seen>,
}

/// The file seen last at the place, and the newer version it said.
struct Seen {
    stamp: Option<Stamp>,
    newer: Option<String>,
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
            seen: Mutex::new(Seen { stamp, newer: None }),
        }
    }

    /// The version of a newer fastgate at this program's place now.
    pub(crate) fn newer(&self) -> Option<String> {
        let place = self.place.as_ref()?;
        let stamp = own_program::stamp(place).ok();
        let mut seen = fastgate_base::sync::lock(&self.seen);
        if stamp != seen.stamp {
            seen.stamp = stamp;
            let said = stamp.and_then(|_| version_of(place));
            seen.newer = said.filter(|version| newer(version, &self.have));
        }
        seen.newer.clone()
    }
}

/// `installs`: fastgate replaces its program itself here. Else a newer release comes with where a
/// person gets it.
fn updates(source: &Source, newest: Option<String>, installs: bool) -> Updates {
    let newer = newest.filter(|version| newer(version, shown()));
    let get = newer.as_ref().filter(|_| !installs);
    let get = get.and_then(|version| source.by_hand(version));
    Updates {
        have: shown().to_owned(),
        cannot: get.map(|download| format!("it {}", by_hand(&download))),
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
        let told = |newest: &str, installs| updates(&source, Some(newest.into()), installs);
        assert_eq!(told("999.0.0", true).cannot, None);
        assert_eq!(told("0.0.1", false).cannot, None, "nothing newer to get");
        let why = told("999.0.0", false).cannot.expect("where to get it");
        assert!(
            why.starts_with("it does not replace itself on Windows yet"),
            "{why}"
        );
        assert!(why.contains("/tag/v999.0.0 download fastgate-"), "{why}");
        assert_eq!(told("999.0.0", false).newer.as_deref(), Some("999.0.0"));
    }
}
