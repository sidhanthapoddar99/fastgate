//! What the live view's Updates rows ask: the newest release known, a look now, and the update.

use super::{DEVELOPMENT, keep, look, program, ready, source};
use crate::version::shown;
use fastgate_tui::updates::Updates;
use fastgate_update::{Checked, newer};
use std::path::Path;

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
    updates(newest)
}

/// Looks for the newest release now.
pub(crate) fn check_now(home: &Path) -> Result<Updates, String> {
    let release = source().and_then(|s| look(&s, home)).map_err(|d| d.cause)?;
    Ok(updates(Some(release.version)))
}

/// Installs the newest release in the place of this program and gives its version.
pub(crate) fn install_newest(home: &Path) -> Result<String, String> {
    let install = || {
        let source = source()?;
        let release = look(&source, home)?;
        if newer(&release.version, shown()) {
            let ready = || ready(home);
            fastgate_update::install(&source, &release, &program()?, false, &ready)?;
        }
        Ok(release.version)
    };
    let version = install().map_err(|d: Box<fastgate_diag::Diagnostic>| d.cause)?;
    match newer(&version, shown()) {
        true => Ok(version),
        false => Err(format!("fastgate {} is the newest release", shown())),
    }
}

fn updates(newest: Option<String>) -> Updates {
    Updates {
        have: shown().to_owned(),
        newer: newest.filter(|version| newer(version, shown())),
        cannot: None,
    }
}
