//! What the paths of one look lead to, each asked of the file system once.

use super::{GuardedPath, Part, canonical, inspect_with};
use crate::executable::is_executable;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

/// The answers of one look at the file system, which every question of that look shares. The folders
/// above a program stand above each other program beside it, and each target of a run looks for the
/// same programs. Nothing here is asked again, so a later look starts with an empty one: only then
/// it sees a program that was replaced, a link that was turned or a folder that moved.
#[derive(Debug, Default)]
pub struct AskedPaths {
    parts: Answers<Part>,
    guarded: Answers<GuardedPath>,
    canonical: Answers<Option<PathBuf>>,
    executable: Answers<bool>,
}

impl AskedPaths {
    /// As [`super::inspect_guarded`].
    pub fn inspect_guarded(&self, path: &Path) -> GuardedPath {
        self.guarded
            .once(path, |path| inspect_with(path, |at| self.part(at)))
    }

    /// As [`super::resolve_guarded`].
    pub fn resolve_guarded(&self, path: &Path) -> Option<PathBuf> {
        self.inspect_guarded(path).safe()
    }

    /// As [`super::canonical`], `None` for a path that does not resolve.
    pub fn canonical(&self, path: &Path) -> Option<PathBuf> {
        self.canonical.once(path, |path| canonical(path).ok())
    }

    /// As [`is_executable`].
    pub fn is_executable(&self, path: &Path) -> bool {
        self.executable.once(path, is_executable)
    }

    /// What the link at `path` says, `None` when no link is there.
    pub fn link(&self, path: &Path) -> Option<PathBuf> {
        match self.part(path) {
            Part::Link(target) => Some(target),
            _ => None,
        }
    }

    fn part(&self, path: &Path) -> Part {
        self.parts.once(path, Part::at)
    }
}

/// One answer for each path. Two threads may ask at the same moment, and both take the first answer.
#[derive(Debug)]
struct Answers<T>(RwLock<HashMap<OsString, T>>);

impl<T> Default for Answers<T> {
    fn default() -> Self {
        Self(RwLock::default())
    }
}

impl<T: Clone> Answers<T> {
    fn once(&self, path: &Path, ask: impl FnOnce(&Path) -> T) -> T {
        let known = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = known.get(path.as_os_str()) {
            return known.clone();
        }
        drop(known);
        let answer = ask(path);
        let mut known = self.0.write().unwrap_or_else(PoisonError::into_inner);
        known.entry(path.into()).or_insert(answer).clone()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::path::{inspect_guarded, resolve_guarded};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A folder with programs, links in every place where one can stand, a loop, a chain of links
    /// longer than any system follows, and places that fastgate never opens.
    fn world() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let at = |path: &str| dir.path().join(path);
        for folder in ["real/bin", ".env.d/bin", "locked/bin"] {
            fs::create_dir_all(at(folder)).unwrap();
        }
        for program in ["real/bin/tool", ".env.d/bin/tool"] {
            fs::write(at(program), "").unwrap();
            fs::set_permissions(at(program), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(at("real/bin/text"), "").unwrap();
        for (link, to) in [
            ("by-folder", "real"),
            ("real/bin/by-name", "tool"),
            ("real/bin/up", "../../by-folder/bin/tool"),
            ("private", ".env.d"),
            ("loop", "loop"),
            ("nowhere", "none/deeper"),
            ("chain0", "real/bin/tool"),
        ] {
            symlink(to, at(link)).unwrap();
        }
        for step in 1..=45 {
            symlink(format!("chain{}", step - 1), at(&format!("chain{step}"))).unwrap();
        }
        dir
    }

    #[test]
    fn a_look_answers_as_the_file_system_does() {
        let dir = world();
        let chains = (0..=45).rev().map(|step| format!("chain{step}"));
        let named = [
            "real/bin/tool",
            "real/bin/text",
            "real/bin/none",
            "real/bin/by-name",
            "real/bin/up",
            "real/bin/tool/below",
            "real/bin/tool/../tool",
            "by-folder/bin/tool",
            "by-folder/../real/bin/tool",
            "private/bin/tool",
            ".env.d/bin/tool",
            "loop/tool",
            "nowhere/tool",
            "nowhere/../real/bin/tool",
            "none/../real/bin/tool",
        ];
        let paths: Vec<_> = (chains.chain(named.map(str::to_owned)))
            .map(|path| dir.path().join(path))
            .collect();
        let asked = AskedPaths::default();
        // The second round answers from what the first one keeps.
        for path in paths.iter().chain(&paths) {
            let why = path.display();
            assert_eq!(asked.inspect_guarded(path), inspect_guarded(path), "{why}");
            assert_eq!(asked.resolve_guarded(path), resolve_guarded(path), "{why}");
            assert_eq!(asked.canonical(path), canonical(path).ok(), "{why}");
            assert_eq!(asked.is_executable(path), is_executable(path), "{why}");
            assert_eq!(asked.link(path), fs::read_link(path).ok(), "{why}");
        }
    }

    #[test]
    fn each_path_is_asked_once() {
        let (answers, asked) = (Answers::default(), std::cell::Cell::new(0));
        for _ in 0..3 {
            let ask = |_: &Path| asked.replace(asked.get() + 1);
            assert_eq!(answers.once(Path::new("/one"), ask), 0);
        }
        assert_eq!(asked.get(), 1);
        // Two names in one folder share every folder above them.
        let dir = world();
        let folder = canonical(dir.path().join("real/bin")).unwrap();
        let asked = AskedPaths::default();
        for name in ["tool", "text", "tool"] {
            assert!(asked.resolve_guarded(&folder.join(name)).is_some());
        }
        let folders = folder.components().count() - 1;
        assert_eq!(asked.parts.0.read().unwrap().len(), folders + 2);
    }

    #[test]
    fn a_look_asks_once_and_the_next_look_asks_again() {
        let dir = world();
        let path = dir.path().join("by-folder/bin/tool");
        let answers = |asked: &AskedPaths| {
            let beside = asked.resolve_guarded(&dir.path().join("by-folder/bin/text"));
            (asked.resolve_guarded(&path), asked.canonical(&path), beside)
        };
        let first = AskedPaths::default();
        let before = answers(&first);
        assert!(before.0.is_some() && before.0 == before.1);
        fs::rename(dir.path().join("real"), dir.path().join("moved")).unwrap();
        fs::remove_file(dir.path().join("by-folder")).unwrap();
        symlink("moved", dir.path().join("by-folder")).unwrap();
        assert_eq!(answers(&first), before);
        let later = answers(&AskedPaths::default());
        let moved = canonical(dir.path().join("moved/bin")).unwrap();
        let at = |name: &str| Some(moved.join(name));
        assert_eq!(later, (at("tool"), at("tool"), at("text")));
    }
}
