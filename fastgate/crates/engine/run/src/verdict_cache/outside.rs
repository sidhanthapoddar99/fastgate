//! What a command reads outside the checkout without naming it: the settings of its programs in the
//! home, and the folders that a variable adds to the search for modules.

use super::python::Place;
use super::reach::Reach;
use super::self_selecting::base;
use fastgate_base::fs::file;
use fastgate_cache::{Unkeyable, ordinary::of_the_system};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The settings files of the programs that read one in the home: the programs, the variable that
/// names the files' folder, that folder below the home without the variable, and the files.
const SETTINGS: [(&[&str], &str, &str, &[&str]); 6] = [
    (&["git"], "HOME", "", &[".gitconfig"]),
    (&["git"], "XDG_CONFIG_HOME", ".config", &["git/config"]),
    (&["go"], "XDG_CONFIG_HOME", ".config", &["go/env"]),
    (&["go"], "HOME", "", &["Library/Application Support/go/env"]),
    (
        &["cargo"],
        "CARGO_HOME",
        ".cargo",
        &["config.toml", "config"],
    ),
    (
        &["bun", "npm", "npx", "pnpm", "yarn"],
        "HOME",
        "",
        &[".npmrc"],
    ),
];

/// One fact for each settings file of a program that the words reach. It is never opened, because
/// it can hold credentials, so its size and its time stand for its contents.
pub(super) fn settings(env: &BTreeMap<String, String>, reach: &Reach) -> Vec<(String, String)> {
    let mut facts = Vec::new();
    let Some(home) = env.get("HOME") else {
        return facts;
    };
    for (programs, variable, below, files) in SETTINGS {
        let named = |word: &String| programs.contains(&base(word));
        if !reach.words.iter().any(named) {
            continue;
        }
        let folder = env.get(variable).map(PathBuf::from);
        let folder = folder.unwrap_or_else(|| Path::new(home).join(below));
        for path in files.iter().map(|name| folder.join(name)) {
            if let Ok(meta) = path.metadata() {
                let time = (meta.modified().ok(), file::changed(&meta));
                let stamp = format!("{} {time:?}", meta.len());
                facts.push((format!("settings in {}", path.display()), stamp));
            }
        }
    }
    facts
}

/// Refuses a folder outside the checkout that a variable adds to the search for modules. Nobody
/// looks at what is in it, so an edit there would be missed.
pub(super) fn modules(place: &Place<'_>) -> Result<(), Unkeyable> {
    let root = place.files.root();
    for name in ["PYTHONPATH", "NODE_PATH"] {
        let Some(value) = place.env.get(name) else {
            continue;
        };
        for folder in std::env::split_paths(value) {
            let folder = fastgate_base::path::canonical(place.cwd.join(folder));
            let Some(folder) = folder.ok().filter(|folder| folder.is_dir()) else {
                continue;
            };
            if !folder.starts_with(root) && !of_the_system(&folder, root) {
                return Err(Unkeyable::new(format!(
                    "the target always runs, because `{name}` names `{}`, which is outside the \
                     checkout, so a change there would not be seen",
                    folder.display()
                )));
            }
        }
    }
    Ok(())
}
