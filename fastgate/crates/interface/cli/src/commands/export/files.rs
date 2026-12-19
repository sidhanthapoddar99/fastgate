//! Which files go in, under which part, and which stay out with why. Only plain files are read:
//! a link can lead out of fastgate's home, and a socket or a pipe holds nothing to read. An
//! environment file never goes in, wherever it lies, because it can hold credentials.

use super::Part;
use fastgate_store::Area;
use std::path::{Path, PathBuf};

/// One file and where it goes in the zip, before its name is scrubbed.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) part: Part,
    pub(super) name: String,
    pub(super) file: PathBuf,
}

/// The files to read, part by part, and the ones left out, by their names in the zip, with why.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) entries: Vec<Entry>,
    pub(super) left_out: Vec<(String, &'static str)>,
}

/// Every file of the export in part order: the settings, fastgate's own records, then the run
/// logs. `config` is every config file the project reads; `root` is the project's folder.
pub(super) fn gather(home: &Path, config: &[PathBuf], root: Option<&Path>) -> Found {
    let mut found = Found::default();
    let own = [Area::Config, Area::Tui].map(|area| area.path(home));
    for file in own.iter().chain(config) {
        let name = settings_name(file, home, root);
        if found.entries.iter().all(|e| e.file != *file) && file.is_file() {
            found.add(Part::Settings, name, file);
        }
    }
    for area in [Area::Queue, Area::Reports, Area::Update] {
        found.walk(Part::Fastgate, &area.path(home), area.name());
    }
    for area in [Area::Logs, Area::Runs] {
        found.walk(Part::RunLogs, &area.path(home), area.name());
    }
    found
}

/// A settings file's name inside its part: under `home/` or `project/` as it lies there.
fn settings_name(file: &Path, home: &Path, root: Option<&Path>) -> String {
    let under = |base: &Path, folder: &str| {
        let inside = file.strip_prefix(base).ok()?;
        Some(format!("{folder}/{}", slashed(inside)))
    };
    let named = file.file_name().map(|n| n.to_string_lossy().into_owned());
    under(home, "home")
        .or_else(|| root.and_then(|root| under(root, "project")))
        .unwrap_or_else(|| format!("other/{}", named.unwrap_or_default()))
}

impl Found {
    fn add(&mut self, part: Part, name: String, file: &Path) {
        if is_env_file(file) {
            let why = "an environment file, which can hold credentials";
            self.left_out
                .push((format!("{}/{name}", part.folder()), why));
            return;
        }
        self.entries.push(Entry {
            part,
            name,
            file: file.to_owned(),
        });
    }

    /// Every plain file under `at`, by name, so two exports of one home list them alike. A
    /// missing folder adds nothing: that home has not kept that part yet.
    fn walk(&mut self, part: Part, at: &Path, name: &str) {
        let Ok(kind) = std::fs::symlink_metadata(at) else {
            return;
        };
        if kind.is_file() {
            self.add(part, name.to_owned(), at);
        } else if kind.is_dir() {
            let Ok(read) = std::fs::read_dir(at) else {
                let why = "a folder that could not be read";
                self.left_out
                    .push((format!("{}/{name}", part.folder()), why));
                return;
            };
            let mut children: Vec<_> = read.flatten().map(|e| e.file_name()).collect();
            children.sort();
            for child in children {
                let inner = format!("{name}/{}", child.to_string_lossy());
                self.walk(part, &at.join(&child), &inner);
            }
        } else {
            let why = "not a plain file";
            self.left_out
                .push((format!("{}/{name}", part.folder()), why));
        }
    }
}

/// `.env`, `.env.local` or `prod.env`: the names environment files take.
fn is_env_file(file: &Path) -> bool {
    let name = file.file_name().map(|n| n.to_string_lossy().to_lowercase());
    name.is_some_and(|n| n.starts_with(".env") || n.ends_with(".env"))
}

/// A relative path with `/` between its parts on every system, as a zip names its files.
fn slashed(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}
