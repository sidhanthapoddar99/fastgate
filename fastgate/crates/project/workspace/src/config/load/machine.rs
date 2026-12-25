//! Selects the folder of the machine settings from the environment and the flags, and reads it.

use super::form::{self, HomeFiles, Wanted};
use super::found::Found;
use super::path;
use crate::config::de::{Sink, read as read_value};
use crate::config::keys::options::CONFIG_DIR;
use crate::config::tree::Node;
use crate::config::tree::source::Source;
use fastgate_base::config_files::OLD_MAIN;
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// The directory in use for the machine settings and how it was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineFolder {
    pub path: PathBuf,
    pub source: Source,
}

/// The folder that the first of `named` gives, or else fastgate's home. A bad one is a fault also
/// where a better one wins.
pub(super) fn choose(
    root: &Path,
    (default, user_home): (Option<&Path>, Option<&Path>),
    named: &[Node],
    found: &mut Found,
) -> Option<MachineFolder> {
    let mut choice = None;
    for node in named {
        let sink = Sink::default();
        let value = read_value::<String>(node, CONFIG_DIR.key, &sink);
        found.faults.extend(sink.into_diagnostics());
        let Some(text) = value else {
            continue;
        };
        match path::expand(root, user_home, &text) {
            Ok(path) => {
                choice.get_or_insert_with(|| MachineFolder {
                    path,
                    source: node.source.clone(),
                });
            }
            Err(why) => found.faults.push(problem(&node.source, why.to_owned())),
        }
    }
    match choice {
        Some(choice) => verify_choice(choice, found),
        None => Some(MachineFolder {
            path: default?.to_path_buf(),
            source: Source::Default,
        }),
    }
}

/// The settings in `folder`. What stays free on the machine comes from its `home` where `folder`
/// says nothing of it.
pub(super) fn read(
    folder: Option<&MachineFolder>,
    home: Option<&Path>,
    found: &mut Found,
) -> HomeFiles {
    let Some(folder) = folder else {
        return HomeFiles::none();
    };
    let is_home = |home: &Path| {
        let real = || fastgate_base::path::canonical(home).ok();
        home == folder.path || real().as_ref() == Some(&folder.path)
    };
    let other = home.filter(|home| !is_home(home));
    let reserve = other.map(|home| form::read_home(home, Wanted::Reserve, found));
    let wanted = if other.is_some() {
        Wanted::Settings
    } else {
        Wanted::All
    };
    let mut chosen = form::read_home(&folder.path, wanted, found);
    if let Some(reserve) = reserve {
        chosen.layers.splice(0..0, reserve.layers);
    }
    chosen
}

fn verify_choice(mut choice: MachineFolder, found: &mut Found) -> Option<MachineFolder> {
    let file = form::home_file(&choice.path);
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            found.faults.push(problem(
                &choice.source,
                format!("{} is not a regular file", file.display()),
            ));
            return None;
        }
        // Whoever reads the folder says what to do with the settings of an older fastgate.
        Err(_) if choice.path.join(OLD_MAIN).is_file() => {}
        Err(error) => {
            found.faults.push(choice.source.place(
                Diagnostic::io(&codes::config::BAD_CONFIG_DIR, &file, "read", &error),
                CONFIG_DIR.key,
            ));
            return None;
        }
    }
    if let Ok(path) = fastgate_base::path::canonical(&choice.path) {
        choice.path = path;
    }
    Some(choice)
}

fn problem(source: &Source, reason: String) -> Diagnostic {
    source.place(
        Diagnostic::error(&codes::config::BAD_CONFIG_DIR, reason),
        CONFIG_DIR.key,
    )
}
