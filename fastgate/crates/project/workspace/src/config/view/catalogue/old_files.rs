//! The config files of an older fastgate in a project, by their names. Nothing reads one as config,
//! but a person may still want to look at it.

use fastgate_base::config_files::OLD_MAIN;
use std::path::{Path, PathBuf};

const NAMED: [&str; 5] = [
    OLD_MAIN,
    "fastgate.local.toml",
    "fastgate.extra.json",
    ".fastgate/reads.toml",
    ".fastgate/skip.toml",
];

/// The folders whose TOML files are all of the old form.
const FOLDERS: [&str; 2] = [".fastgate/boundaries", ".fastgate/local"];

/// The files of the old form in `root`, as paths from there.
pub(super) fn old_files(root: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = NAMED.map(PathBuf::from).into();
    for folder in FOLDERS {
        let entries = std::fs::read_dir(root.join(folder))
            .into_iter()
            .flatten()
            .flatten();
        let names = entries.map(|entry| Path::new(folder).join(entry.file_name()));
        all.extend(names.filter(|file| file.extension().is_some_and(|ending| ending == "toml")));
    }
    all.retain(|file| root.join(file).is_file());
    all.sort();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_files_of_the_old_form_are_listed() {
        let root = tempfile::tempdir().expect("temp");
        let boundaries = root.path().join(".fastgate/boundaries");
        std::fs::create_dir_all(&boundaries).expect("folder");
        for file in ["fastgate.toml", ".fastgate/fastgate.yaml", "Cargo.toml"] {
            std::fs::write(root.path().join(file), "").expect("write");
        }
        for file in ["api.toml", "api.yaml"] {
            std::fs::write(boundaries.join(file), "").expect("write");
        }
        let old = [".fastgate/boundaries/api.toml", "fastgate.toml"].map(PathBuf::from);
        assert_eq!(old_files(root.path()), old);
    }
}
