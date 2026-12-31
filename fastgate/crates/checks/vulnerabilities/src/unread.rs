//! Counts what a project takes from outside in a form that no list here is held against, so that a
//! form nobody read never looks clean. A count needs no version, so lines are read as text.

mod installs;

use crate::check::LONGEST;
use crate::lockfile;
use fastgate_base::fs::regular;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// How many things of each form nothing looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    /// Container images, each name once.
    pub images: usize,
    /// Libraries whose files lie in the project itself.
    pub copied_libraries: usize,
    /// Commands in scripts and CI files that install a package by its name.
    pub installs: usize,
    /// Files of CI systems whose steps nothing here reads.
    pub ci_files: usize,
}

impl Unread {
    /// `11 images, 2 copied libraries, 9 installs in scripts`, or nothing.
    pub fn words(&self) -> Option<String> {
        let all = [
            (self.images, "image", "images"),
            (self.copied_libraries, "copied library", "copied libraries"),
            (self.installs, "install in scripts", "installs in scripts"),
            (
                self.ci_files,
                "file of another CI system",
                "files of another CI system",
            ),
        ];
        let words: Vec<String> = (all.into_iter())
            .filter(|(count, ..)| *count > 0)
            .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
            .collect();
        (!words.is_empty()).then(|| words.join(", "))
    }
}

/// What the lines of a file can name beside their own text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// `FROM name`, and the commands of an image's recipe.
    Recipe,
    /// `image: name`, and commands.
    Services,
    /// Commands alone.
    Commands,
}

/// Files of CI systems that have no reader here.
const OTHER_CI: [&str; 9] = [
    ".gitlab-ci.yml",
    ".travis.yml",
    ".drone.yml",
    ".woodpecker.yml",
    ".buildkite/pipeline.yml",
    ".circleci/config.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    "Jenkinsfile",
];

/// Folders where a project keeps other people's code, each library in a folder or a file.
const COPIED: [&str; 5] = [
    "vendor",
    "third_party",
    "third-party",
    "3rdparty",
    "node_modules",
];

/// Files beside the copied libraries that are none themselves.
const BESIDE: [&str; 11] = [
    "md", "txt", "toml", "json", "yml", "yaml", "lock", "bazel", "bzl", "cmake", "mod",
];

/// Counts in `files`, the project's paths. `read` has the bytes of those that were read already.
pub(crate) fn count<'a>(
    root: &Path,
    files: &[String],
    excluded: &dyn Fn(&str) -> bool,
    read: &dyn Fn(&str) -> Option<&'a [u8]>,
) -> Unread {
    let (mut copied, mut listed) = (BTreeSet::new(), BTreeSet::new());
    let mut all = Lines::default();
    let mut unread = Unread::default();
    for path in files {
        if let Some((folder, library)) = library(path) {
            // Such a list says that a lockfile names these copies, so they are checked there.
            match path[folder.len()..].rsplit('/').next() {
                Some("modules.txt" | ".cargo-checksum.json") => {
                    listed.insert(folder);
                }
                _ => {
                    let new = library.map(|library| (folder, library));
                    let new = new.filter(|new| !copied.contains(new) && !excluded(path));
                    copied.extend(new);
                }
            }
            continue;
        }
        let other = OTHER_CI.contains(&path.as_str());
        let Some(holds) = holds(path, other).filter(|_| !excluded(path)) else {
            continue;
        };
        unread.ci_files += usize::from(other);
        match read(path) {
            Some(bytes) => all.add(holds, bytes),
            None => {
                if let Ok(Some(bytes)) = regular::read(&root.join(path), LONGEST) {
                    all.add(holds, &bytes);
                }
            }
        }
    }
    let ours = |(folder, _): &&(&str, &str)| !listed.contains(folder);
    unread.copied_libraries = copied.iter().filter(ours).count();
    unread.images = all.images.len();
    unread.installs = all.installs;
    unread
}

/// The outermost folder of other people's code that `path` is in, and the library there. `None`
/// for the library of a file that only lies beside them.
fn library(path: &str) -> Option<(&str, Option<&str>)> {
    let (mut at, mut names) = (0, path.split('/'));
    names.find(|name| {
        at += name.len() + 1;
        COPIED.contains(name)
    })?;
    let (folder, inside) = (path.get(..at)?, path.get(at..)?);
    let mut ends = inside.match_indices('/').map(|(end, _)| end);
    // A scope of npm holds packages.
    let end = ends.nth(usize::from(inside.starts_with('@')));
    let library = match end {
        Some(end) => Some(&inside[..end]),
        None => Path::new(inside)
            .extension()
            .and_then(|end| end.to_str())
            .filter(|end| !BESIDE.contains(end))
            .map(|_| inside),
    };
    Some((folder, library))
}

fn holds(path: &str, other_ci: bool) -> Option<Holds> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    let yaml = matches!(end, "yml" | "yaml");
    let service = stem.strip_prefix("docker-").unwrap_or(stem);
    let service = service.strip_prefix("compose");
    let compose = service.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']));
    let ci = || lockfile::kind(path).is_some_and(|(language, _)| language.is_ci());
    if [stem, end, name].iter().any(|part| matches!(*part, "Dockerfile" | "Containerfile")) {
        Some(Holds::Recipe)
    } else if other_ci || (yaml && compose) || ci() {
        Some(Holds::Services)
    } else if matches!(end, "sh" | "bash" | "zsh" | "ps1" | "mk")
        || matches!(name, "Makefile" | "GNUmakefile" | "justfile" | "Justfile" | "Taskfile.yml")
    {
        Some(Holds::Commands)
    } else {
        None
    }
}

/// What was counted in the lines read so far.
#[derive(Default)]
struct Lines {
    images: BTreeSet<String>,
    installs: usize,
}

impl Lines {
    fn add(&mut self, holds: Holds, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let (mut long, mut stages) = (String::new(), BTreeSet::from(["scratch".to_owned()]));
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            // A command goes on in the next line.
            if let Some(start) = line.strip_suffix('\\') {
                long.push_str(start);
                long.push(' ');
                continue;
            }
            long.push_str(line);
            let image = match holds {
                Holds::Recipe => from(&long, &mut stages),
                Holds::Services => service(&long),
                Holds::Commands => None,
            };
            match image {
                Some(image) => {
                    self.images.insert(image);
                }
                None => self.installs += installs::count(&long),
            }
            long.clear();
        }
    }
}

/// The image of a line `FROM image AS stage`. An earlier stage is none.
fn from(line: &str, stages: &mut BTreeSet<String>) -> Option<String> {
    let mut words = line.split_whitespace();
    words.next().filter(|word| word.eq_ignore_ascii_case("from"))?;
    let mut words = words.skip_while(|word| word.starts_with("--"));
    let image = words.next()?.to_owned();
    let ours = stages.contains(&image.to_lowercase());
    if words.next().is_some_and(|word| word.eq_ignore_ascii_case("as")) {
        stages.extend(words.next().map(str::to_lowercase));
    }
    (!ours).then_some(image)
}

/// The image of a line such as `image: postgres:17` or `uses: docker://alpine`.
fn service(line: &str) -> Option<String> {
    let (key, value) = line.trim_start_matches("- ").split_once(':')?;
    let value = value.split(" #").next().unwrap_or_default();
    let value = value.trim().trim_matches(['"', '\'']);
    let image = match key.trim() {
        // An action's own recipe is read by itself.
        "image" if value == "Dockerfile" => return None,
        "image" | "container" => value.strip_prefix("docker://").unwrap_or(value),
        "uses" => value.strip_prefix("docker://")?,
        _ => return None,
    };
    // A mapping or a list names its image in a line of its own.
    let plain = !image.is_empty() && !image.starts_with(['{', '[', '&', '*', '|', '>']);
    plain.then(|| image.to_owned())
}

#[cfg(test)]
mod tests;
