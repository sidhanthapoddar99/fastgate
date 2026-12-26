//! Which files go in, under which part, and which stay out with why. Every file of the home is
//! found and later read from the home's own folder held open, never through a link, because a
//! link can lead anywhere on the machine; a link, a socket or a pipe is listed instead. An
//! environment file or folder never goes in, wherever it lies, because it can hold credentials.
//! Nor does what one of fastgate's processes keeps for another.

use super::Part;
use crate::commands::cache;
use crate::commands::report::redact;
use fastgate_base::fs::beneath::Beneath;
use fastgate_base::fs::regular;
use fastgate_store::Area;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Why a link is never read.
pub(super) const LINK: &str = "a link, which can lead out of fastgate's home";
/// Why an environment file or folder never goes in.
pub(super) const ENV: &str = "an environment file, which can hold credentials";
/// Why the files that one of fastgate's processes keeps for another stay out.
pub(super) const OWN: &str = "for fastgate's own processes, not for a person to read";
/// The longest `.project-id` file read.
const ID_LONGEST: u64 = 512;

/// fastgate's home, held open, so each name in it is opened beneath it and never through a link.
pub(super) struct Held {
    pub(super) root: PathBuf,
    folder: Beneath,
}

impl Held {
    pub(super) fn open(root: &Path) -> Result<Self, String> {
        let folder = Beneath::open(root).map_err(|e| {
            format!(
                "fastgate's home {} could not be opened: {e}",
                root.display()
            )
        })?;
        Ok(Self {
            root: root.to_owned(),
            folder,
        })
    }

    /// The absolute path of `inside`, only to list a folder: each file is opened beneath the
    /// held folder.
    fn path(&self, inside: &Path) -> PathBuf {
        self.root.join(inside)
    }
}

/// Where a file is read from: the home, by its path inside it, or a config file the project reads.
#[derive(Debug)]
pub(super) enum From {
    Home(PathBuf),
    Project(PathBuf),
}

/// One file and where it goes in the zip, its part's folder left off.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) part: Part,
    pub(super) name: String,
    pub(super) from: From,
}

/// The files to read, part by part, and the ones left out, by their names in the zip, with why.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) entries: Vec<Entry>,
    pub(super) left_out: Vec<(String, &'static str)>,
}

/// Every project the home keeps runs of, each under a name that says nothing, `project-<n>`,
/// because the folders' names and the store's rows spell a project's name, in any case.
#[derive(Debug, Default)]
pub(super) struct Projects {
    /// A per-project folder's name to the project's plain name.
    folders: HashMap<String, String>,
    /// A project's ID, and its name without the ID's hex part, lowercased, to its plain name.
    ids: HashMap<String, String>,
    /// How many plain names are given.
    given: usize,
    /// Every spelling of every project's name, for the scrubber.
    pub(super) names: Vec<String>,
}

impl Projects {
    /// The projects whose folders `Logs`, `Runs` and `Cache` hold, numbered in the order of their
    /// IDs, so two exports of one home name them alike.
    pub(super) fn read(home: &Held) -> Self {
        let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for area in [Area::Logs, Area::Runs, Area::Cache] {
            for folder in folders(home, Path::new(area.name())) {
                if area == Area::Cache && !cache::project_name(folder.as_ref()) {
                    continue;
                }
                if is_env_name(&folder) {
                    continue;
                }
                let marker = Path::new(area.name())
                    .join(&folder)
                    .join(fastgate_store::PROJECT_ID_FILE);
                let key = read_id(home, &marker).unwrap_or_else(|| stem(&folder).to_owned());
                keys.entry(key.to_lowercase()).or_default().push(folder);
            }
        }
        let mut projects = Self::default();
        for (key, folders) in keys {
            let plain = projects.remember(&key);
            projects
                .names
                .extend(redact::project_names(None, Some(&key)));
            for folder in folders {
                projects.names.push(stem(stem(&folder)).to_owned());
                projects.folders.insert(folder, plain.clone());
            }
        }
        projects.names.retain(|n| !n.is_empty());
        projects.names.sort();
        projects.names.dedup();
        projects
    }

    /// The plain name of the project `value` names, by its ID or its name in any case; a project
    /// no folder holds takes the next number.
    pub(super) fn plain(&mut self, value: &str) -> String {
        let key = value.trim().to_lowercase();
        match self.ids.get(&key) {
            Some(plain) => plain.clone(),
            None => self.remember(&key),
        }
    }

    /// Gives the project `key` names the next plain name.
    fn remember(&mut self, key: &str) -> String {
        self.given += 1;
        let plain = format!("project-{}", self.given);
        self.ids.insert(key.to_owned(), plain.clone());
        self.ids
            .entry(stem(key).to_owned())
            .or_insert(plain.clone());
        plain
    }
}

/// `name-1a2b3c` without its last part, which fastgate adds.
fn stem(name: &str) -> &str {
    name.rsplit_once('-').map_or(name, |(stem, _)| stem)
}

/// The names of the folders, never links, in the home's folder `inside`, sorted.
fn folders(home: &Held, inside: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(home.path(inside)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The ID a per-project folder's marker holds, read without following a link.
fn read_id(home: &Held, marker: &Path) -> Option<String> {
    let opened = home.folder.open_regular(marker).ok()?;
    let mut text = String::new();
    opened.take(ID_LONGEST).read_to_string(&mut text).ok()?;
    let id = text.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// Every file of the export in part order: the settings, fastgate's own records, then the run
/// logs, each project's under its plain name. `config` is every config file the project reads;
/// `root` is the project's folder.
pub(super) fn gather(
    home: &Held,
    projects: &Projects,
    config: &[PathBuf],
    root: Option<&Path>,
) -> Found {
    let mut found = Found::default();
    let always = [Area::Config, Area::Tui].map(|area| PathBuf::from(area.name()));
    let of_home = config
        .iter()
        .filter_map(|file| file.strip_prefix(&home.root).ok());
    let others = of_home.filter(|inside| always.iter().all(|known| known != inside));
    for inside in always.iter().map(PathBuf::as_path).chain(others) {
        let name = format!("home/{}", slashed(inside));
        found.one(home, Part::Settings, name, inside);
    }
    for file in config {
        if file.starts_with(&home.root) {
            continue;
        }
        let name = settings_name(file, root);
        // Judged by the file's own path, inside the project where it lies there, because the
        // name in the zip keeps only the last part of a path outside it.
        let own = root.and_then(|r| file.strip_prefix(r).ok()).unwrap_or(file);
        if is_env_name(&name) || is_env_name(&own.to_string_lossy()) {
            found.leave_out(Part::Settings, &name, ENV);
        } else {
            found.entries.push(Entry {
                part: Part::Settings,
                name,
                from: From::Project(file.clone()),
            });
        }
    }
    for area in [Area::Queue, Area::Reports, Area::Update] {
        found.walk(home, Part::Fastgate, Path::new(area.name()), area.name());
    }
    for area in [Area::Logs, Area::Runs] {
        let inside = Path::new(area.name());
        let Ok(read) = std::fs::read_dir(home.path(inside)) else {
            continue;
        };
        let mut children: Vec<String> = read
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        children.sort();
        for child in children {
            let name = format!("{}/{child}", area.name());
            // Left out before it could take a project's plain name and hide what it is.
            if is_env_name(&child) {
                found.leave_out(Part::RunLogs, &name, ENV);
                continue;
            }
            let plain = projects
                .folders
                .get(&child)
                .map_or(child.as_str(), String::as_str);
            let name = format!("{}/{plain}", area.name());
            found.walk(home, Part::RunLogs, &inside.join(&child), &name);
        }
    }
    found
}

/// A project's config file's name inside the settings: under `project/` as it lies there.
fn settings_name(file: &Path, root: Option<&Path>) -> String {
    match root.and_then(|root| file.strip_prefix(root).ok()) {
        Some(inside) => format!("project/{}", slashed(inside)),
        None => {
            let named = file.file_name().map(|n| n.to_string_lossy().into_owned());
            format!("other/{}", named.unwrap_or_default())
        }
    }
}

impl Found {
    fn leave_out(&mut self, part: Part, name: &str, why: &'static str) {
        self.left_out
            .push((format!("{}/{name}", part.folder()), why));
    }

    /// Whether what is at `inside` in the home, which the export names `name`, stays out by its name
    /// alone. An environment file is listed itself. What is for fastgate's own processes is listed
    /// once for each kind, because every run can leave some.
    fn keeps_out(&mut self, part: Part, name: &str, inside: &Path) -> bool {
        if is_env_name(name) || is_env_name(&inside.to_string_lossy()) {
            self.leave_out(part, name, ENV);
            return true;
        }
        let last = name.rsplit('/').next().unwrap_or(name);
        let kind = match part {
            // A name in a run's folder starts with a dot only when no person reads what it holds.
            Part::RunLogs if last.starts_with('.') => format!("**/{last}"),
            Part::Fastgate if fastgate_queue::store::is_handed(last) => {
                let ending = last.rsplit('.').next().unwrap_or(last);
                format!("queue/**/*.{ending}")
            }
            _ => return false,
        };
        let listed = (format!("{}/{kind}", part.folder()), OWN);
        if !self.left_out.contains(&listed) {
            self.left_out.push(listed);
        }
        true
    }

    /// What is at `inside` in the home, which the export names `name`: a plain file is added,
    /// a folder walked, and anything else listed with why.
    fn one(&mut self, home: &Held, part: Part, name: String, inside: &Path) {
        if self.keeps_out(part, &name, inside) {
            return;
        }
        let Ok(meta) = std::fs::symlink_metadata(home.path(inside)) else {
            return;
        };
        if meta.file_type().is_symlink() {
            self.leave_out(part, &name, LINK);
        } else if meta.is_dir() {
            self.walk(home, part, inside, &name);
        } else if meta.is_file() {
            self.entries.push(Entry {
                part,
                name,
                from: From::Home(inside.to_owned()),
            });
        } else {
            self.leave_out(part, &name, "not a plain file");
        }
    }

    /// Every plain file under the home's folder `inside`, by name, so two exports of one home
    /// list them alike. A missing folder adds nothing: that home has not kept that part yet.
    fn walk(&mut self, home: &Held, part: Part, inside: &Path, name: &str) {
        let Ok(meta) = std::fs::symlink_metadata(home.path(inside)) else {
            return;
        };
        if self.keeps_out(part, name, inside) {
            return;
        }
        if !meta.is_dir() {
            return self.one(home, part, name.to_owned(), inside);
        }
        let Ok(read) = std::fs::read_dir(home.path(inside)) else {
            return self.leave_out(part, name, "a folder that could not be read");
        };
        let mut children: Vec<_> = read.flatten().map(|e| e.file_name()).collect();
        children.sort();
        for child in children {
            let inner = format!("{name}/{}", child.to_string_lossy());
            self.one(home, part, inner, &inside.join(&child));
        }
    }
}

/// `.env`, `.env.local`, `prod.env` or a folder `.env.d`: the names environment files take, in
/// any part of `name`.
fn is_env_name(name: &str) -> bool {
    name.split(['/', '\\']).any(|part| {
        let part = part.to_lowercase();
        part.starts_with(".env") || part.ends_with(".env")
    })
}

/// A relative path with `/` between its parts on every system, as a zip names its files.
fn slashed(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// The bytes of the file `from` names, at most `longest` of them, never through a link: a home
/// file is opened beneath the held home, so a link anywhere on its way is refused.
pub(super) fn read(home: &Held, from: &From, longest: usize) -> Result<Vec<u8>, &'static str> {
    let refused = |why: regular::Refused| match why {
        regular::Refused::NotRegular("a symbolic link") => LINK,
        regular::Refused::NotRegular(_) => "not a plain file",
        regular::Refused::TooLong => "longer than an export reads",
        regular::Refused::Failed(_) => "gone or unreadable when it was read",
    };
    match from {
        From::Home(inside) => match home.folder.open_regular(inside) {
            Ok(file) => regular::read_from(file, longest).map_err(refused),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err("gone or unreadable when it was read")
            }
            Err(_) => Err("could not be opened without following a link"),
        },
        From::Project(path) => match regular::read(path, longest) {
            Ok(Some(bytes)) => Ok(bytes),
            Ok(None) => Err("gone or unreadable when it was read"),
            Err(why) => Err(refused(why)),
        },
    }
}
