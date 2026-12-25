//! The project's files as Git lists them. Every question about the project is answered from this
//! list, and a file is opened only to read it as a manifest.

use crate::config::in_project_folder;
use fastgate_base::fs::regular::{self, Refused};
use std::path::Path;

/// Folders whose manifests are data of a test, or other people's code, and no project.
const TEST_DATA: &str = "fixtures __fixtures__ testdata test-data vendor third_party";

pub(super) struct Tree<'a> {
    root: &'a Path,
    /// Sorted, relative to the root, with `/` between folders, and none from a test data folder or
    /// the project's own folder, so no question about the project ever counts fastgate's config.
    files: Vec<&'a str>,
}

impl<'a> Tree<'a> {
    pub(super) fn new(root: &'a Path, files: &'a [String]) -> Self {
        let data = |file: &str| {
            folder(file)
                .split('/')
                .any(|part| TEST_DATA.split(' ').any(|data| data == part))
        };
        let mut files: Vec<&str> = files.iter().map(String::as_str).collect();
        files.retain(|file| !data(file) && !in_project_folder(file));
        files.sort_unstable();
        Self { root, files }
    }

    /// Every file below `dir`, at any depth.
    pub(super) fn under<'t>(&'t self, dir: &'t str) -> impl Iterator<Item = &'a str> + 't {
        let start = self.files.partition_point(|file| *file < dir);
        self.files[start..]
            .iter()
            .copied()
            .skip_while(move |file| !within(file, dir))
            .take_while(move |file| within(file, dir))
    }

    /// Every file that has this name, the highest folder first.
    pub(super) fn named(&self, wanted: &str) -> Vec<&'a str> {
        let mut found = self.files.clone();
        found.retain(|file| name(file) == wanted);
        found.sort_by_key(|file| file.matches('/').count());
        found
    }

    pub(super) fn has(&self, dir: &str, name: &str) -> bool {
        self.files.binary_search(&join(dir, name).as_str()).is_ok()
    }

    /// A manifest's text, or why it could not be read. No link is followed.
    pub(super) fn read(&self, file: &str) -> Result<String, String> {
        const LIMIT: usize = 8 << 20;
        match regular::read(&self.root.join(file), LIMIT) {
            Ok(Some(bytes)) => std::io::read_to_string(&*bytes).map_err(|why| why.to_string()),
            Ok(None) => Err("the file is gone".into()),
            Err(Refused::Failed(why)) => Err(why.to_string()),
            Err(Refused::NotRegular(_)) => Err("manifest is not a regular file".into()),
            Err(Refused::TooLong) => Err("manifest exceeds the size limit".into()),
        }
    }

    pub(super) fn toml(&self, file: &str) -> Result<toml::Table, String> {
        toml::from_str(&self.read(file)?)
            .map_err(|why| format!("is not valid TOML: {}", why.message()))
    }

    pub(super) fn json(&self, file: &str) -> Result<serde_json::Value, String> {
        let text = self.read(file)?;
        // The package managers read past a byte order mark, which JSON does not know.
        serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|why| format!("is not valid JSON: {why}"))
    }
}

/// The folder of a file or a folder, empty for the project root.
pub(crate) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

pub(crate) fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// Whether `path` is `dir` or lies below it.
pub(crate) fn within(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `dir` and each folder above it, the nearest first and the project root last.
pub(crate) fn upward(dir: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(dir), |dir| (!dir.is_empty()).then(|| folder(dir)))
}

/// Where `path`, written in a manifest in `dir`, leads. `None` when it leaves the project.
pub(crate) fn resolve(dir: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    if path.starts_with('/') {
        return None;
    }
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}
