//! A warning that names the config files of fastgate 0.8 that lie beside the new ones.

use fastgate_base::config_files::{OLD_MAIN, PROJECT};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::migrate::form::steps;
use std::path::{Path, PathBuf};

pub(super) fn warning(loaded: &Loaded) -> Option<Diagnostic> {
    // A debug build may still read the old files, and then they are the config.
    let new = loaded.file.ends_with(PROJECT);
    let old = new.then(|| steps::leftovers(&loaded.root))?;
    (!old.is_empty()).then(|| about(&old))
}

fn about(old: &[PathBuf]) -> Diagnostic {
    let names = old.iter().map(|file| format!("`{}`", file.display()));
    let why = format!(
        "nothing reads these files of fastgate 0.8 any more: {}",
        names.collect::<Vec<_>>().join(", ")
    );
    // Without the main file there is nothing left to move, and the command only lists the rest.
    let next = match old.iter().any(|file| file == Path::new(OLD_MAIN)) {
        true => "fastgate config migrate --remove-old",
        false => "fastgate config migrate",
    };
    Diagnostic::warning(&codes::config::OLD_FILES, why).next(next)
}
