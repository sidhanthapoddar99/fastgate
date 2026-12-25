//! What names the config files of fastgate 0.8 that lie beside the new ones: a warning for those of
//! the project, and a hint for the one of this computer, which stays while a project needs 0.8.

use fastgate_base::config_files::{OLD_MAIN, PROJECT};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::form::home::old_beside_new;
use fastgate_workspace::config::migrate::form::steps;
use std::path::{Path, PathBuf};

pub(super) fn hint(loaded: &Loaded) -> Option<String> {
    let home = &loaded.machine_folder.as_ref()?.path;
    let old = old_beside_new(home)?;
    Some(format!(
        "{} is for fastgate 0.8 only. Keep it until no project of this computer needs 0.8 any \
         more, then delete it",
        old.display()
    ))
}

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
