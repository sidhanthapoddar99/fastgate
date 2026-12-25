//! The config of a test's project, as the files of `.fastgate/`.

use super::load::{FASTIGNORE, PROJECT_FOLDER};
use fastgate_base::config_files::{MAIN, OLD_MAIN};
use std::fs;
use std::path::Path;

/// Writes `files` as the whole config of the project `root`, in the place of the one that stood
/// there. Each has its name below `.fastgate/`, such as `boundaries/api.yaml`, but `.fastignore`,
/// which stands at the root. A `fastgate.yaml` that is not among them is empty.
#[track_caller]
pub fn write(root: &Path, files: &[(&str, &str)]) {
    let folder = root.join(PROJECT_FOLDER);
    // Not each of them is there.
    let _ = fs::remove_dir_all(&folder);
    let _ = fs::remove_file(root.join(OLD_MAIN));
    let _ = fs::remove_file(root.join(FASTIGNORE));
    for (name, text) in [(MAIN, "")].iter().chain(files) {
        let path = match *name {
            FASTIGNORE => root.join(FASTIGNORE),
            name => folder.join(name),
        };
        fs::create_dir_all(path.parent().expect("a folder")).expect("the config's folder");
        fs::write(path, text).expect("a file of the config");
    }
}
