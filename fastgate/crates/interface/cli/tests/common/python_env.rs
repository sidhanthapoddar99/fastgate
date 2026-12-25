//! Copies of the environment with pytest that `FG_PYTEST_PYTHON` names, so a test can change the
//! installed packages.

use std::fs;
use std::path::{Path, PathBuf};

/// Copies a folder, with each link as what it leads to.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a folder");
    for entry in fs::read_dir(from).expect("a folder") {
        let entry = entry.expect("an entry");
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to);
        } else {
            fs::copy(&from, &to).expect("a copy");
        }
    }
}

/// Copies the environment to `home`. Returns the folder of its packages.
pub(crate) fn copy_environment(home: &Path) -> PathBuf {
    let python = std::env::var_os("FG_PYTEST_PYTHON").expect("a Python with pytest");
    let python = PathBuf::from(python);
    let given = python.ancestors().nth(2).expect("an environment");
    copy(&given.join("lib"), &home.join("lib"));
    fs::copy(given.join("pyvenv.cfg"), home.join("pyvenv.cfg")).expect("a copy");
    fs::create_dir(home.join("bin")).expect("a folder");
    let real = python.canonicalize().expect("a Python");
    std::os::unix::fs::symlink(real, home.join("bin/python")).expect("a link");
    let lib = fs::read_dir(home.join("lib")).expect("a folder").next();
    lib.expect("a version")
        .expect("an entry")
        .path()
        .join("site-packages")
}

/// [`copy_environment`] with nothing that loads code by itself: no plugin and no `.pth` file. The
/// environment of the machine also holds pytest-xdist, which is such a plugin.
pub(crate) fn copy_without_plugins(home: &Path) -> PathBuf {
    let site = copy_environment(home);
    for entry in fs::read_dir(&site).expect("a folder") {
        let path = entry.expect("an entry").path();
        let points = path.join("entry_points.txt");
        if points.is_file() {
            fs::write(points, "").expect("written");
        }
        if path.extension().is_some_and(|ending| ending == "pth") {
            fs::remove_file(&path).expect("removed");
        }
    }
    site
}
