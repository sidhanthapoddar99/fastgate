//! A scratch copy of some of Studio's units, for planting faults where Studio never sees them.

use crate::studio::Studio;
use std::fs;
use std::path::Path;

/// Studio's tracked files under some folders, and the root's own tracked files, copied into a
/// temporary folder at the same paths. The folders git ignores that the tools need, such as
/// `node_modules` and `.venv`, are links to Studio's, so nothing is installed and nothing in
/// Studio is written: every tool the harness runs writes only its own cache in the copy.
pub struct Scratch {
    dir: tempfile::TempDir,
    files: Vec<String>,
}

impl Scratch {
    pub fn copy(studio: &Studio, folders: &[&str], links: &[&str]) -> Self {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let files: Vec<String> = studio
            .tracked()
            .into_iter()
            .filter(|f| !f.contains('/') || folders.iter().any(|d| under(f, d)))
            .collect();
        for f in &files {
            let to = dir.path().join(f);
            fs::create_dir_all(to.parent().expect("a file has a folder")).expect("mkdir");
            fs::copy(studio.root.join(f), &to)
                .unwrap_or_else(|e| panic!("copy {f} from Studio: {e}"));
        }
        for link in links {
            let from = studio.root.join(link);
            assert!(
                from.is_dir(),
                "Studio has no {link}; install its packages first"
            );
            let to = dir.path().join(link);
            fs::create_dir_all(to.parent().expect("a link has a folder")).expect("mkdir");
            std::os::unix::fs::symlink(&from, &to).expect("link");
        }
        Self { dir, files }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The copied files, as git would list them in the copy.
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// Writes a new file, or replaces one, and lists it.
    pub fn plant(&mut self, path: &str, text: &str) {
        let to = self.dir.path().join(path);
        fs::create_dir_all(to.parent().expect("a file has a folder")).expect("mkdir");
        fs::write(&to, text).expect("plant");
        if !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_owned());
            self.files.sort();
        }
    }
}

fn under(file: &str, folder: &str) -> bool {
    file.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}
