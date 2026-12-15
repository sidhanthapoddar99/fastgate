//! What stands for each thing that a test file opened, as the checkout is now.

use super::Configures;
use crate::declared::Whole;
use crate::files::{Files, Kind};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

/// What a record holds of a path or a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum With {
    /// The content of the file, or that a folder or nothing is there.
    File,
    /// The names in the folder.
    Folder,
    /// Every path below the folder.
    Tree,
    /// Every file that an import of this name could find.
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Thing(pub With, pub String);

impl fmt::Display for Thing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            With::File => write!(f, "`{}`", self.1),
            With::Folder | With::Tree => write!(f, "the list of files in `{}/`", self.1),
            With::Name => write!(f, "the list of files named `{}`", self.1),
        }
    }
}

pub(super) struct Checkout<'a> {
    whole: &'a Whole,
    files: &'a Files,
    configures: &'a Configures<'a>,
    /// Each name that an import can give, with the digest of the files that could answer.
    names: OnceCell<BTreeMap<String, String>>,
}

impl<'a> Checkout<'a> {
    pub(super) fn of(whole: &'a Whole, configures: &'a Configures<'a>) -> Self {
        Self {
            configures,
            whole,
            files: whole.listed(),
            names: OnceCell::new(),
        }
    }

    /// What stands for `thing`, or `None` where nothing can.
    pub(super) fn state(&self, Thing(with, text): &Thing) -> Option<String> {
        match with {
            With::File => self.file(text),
            With::Folder | With::Tree if self.unlisted(text) => None,
            With::Folder => {
                let below = self.files.below(text);
                let first = below.map(|path| path.split('/').next().unwrap_or(path));
                Some(digest(first.collect::<BTreeSet<_>>()))
            }
            With::Tree => Some(digest(self.files.below(text))),
            With::Name => {
                let names = self.names.get_or_init(|| names(self.files.below("")));
                Some(names.get(text).cloned().unwrap_or_else(|| "none".into()))
            }
        }
    }

    fn file(&self, text: &str) -> Option<String> {
        let path = Path::new(text);
        let there = self.files.file(path);
        if let Some(there) = there.filter(|there| there.kind != Kind::Absent) {
            let run = if there.executable { "x" } else { "" };
            return Some(format!("{}{run}", hex::encode(there.digest)));
        }
        if self.files.below(text).next().is_some() {
            return Some("folder".into());
        }
        // Git lists nothing there. What the disk holds all the same is a file that Git ignores, or
        // one whose listed name has other letters on a disk that takes either.
        let full = self.files.root().join(path);
        let gone = std::fs::symlink_metadata(&full).is_err_and(|why| {
            matches!(
                why.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            )
        });
        match gone {
            true => Some("nothing".into()),
            false => self
                .whole
                .answers_for(&full)
                .then(|| "held by the key".into()),
        }
    }

    /// Whether there is a folder at `text` in which Git lists nothing, and that no key holds.
    fn unlisted(&self, text: &str) -> bool {
        let full = self.files.root().join(text);
        let listed = text.is_empty() || self.files.below(text).next().is_some();
        !listed && full.exists() && !self.whole.answers_for(&full)
    }

    /// The digest of every file that configures a tool, and of every link.
    pub(super) fn configs(&self) -> [u8; 32] {
        self.files.digest(&|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_none_or(self.configures)
                || self
                    .files
                    .file(path)
                    .is_some_and(|file| file.kind == Kind::Link)
        })
    }
}

fn digest<'t>(lines: impl IntoIterator<Item = &'t str>) -> String {
    let mut hash = Sha256::new();
    for line in lines {
        hash.update(line);
        hash.update([0]);
    }
    hex::encode(hash.finalize())
}

/// The names under which an import finds the files at `paths`, each with the digest of its files.
fn names<'p>(paths: impl Iterator<Item = &'p str>) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for path in paths {
        for name in offered(path) {
            found.entry(name).or_default().push(path);
        }
    }
    let found = found.into_iter();
    found.map(|(name, paths)| (name, digest(paths))).collect()
}

/// The names that the file at `path` answers to: its own with each ending left out, and for an
/// index file its folder's. A test file answers only to names that say so.
fn offered(path: &str) -> Vec<String> {
    let lower = path.to_lowercase();
    let (folder, name) = lower.rsplit_once('/').unwrap_or(("", &lower));
    let mut offers = vec![name.to_owned()];
    let mut rest = name;
    while let Some((start, end)) = rest.rsplit_once('.') {
        if start.is_empty() || matches!(end, "test" | "spec") {
            break;
        }
        offers.push(start.to_owned());
        rest = start;
    }
    if rest == "index"
        && let Some(parent) = folder.rsplit('/').next()
    {
        offers.push(parent.to_owned());
    }
    offers
}

/// The names that a new file could have to answer an import of `request`. Its ending counts for
/// nothing, because a file can answer to the name of what a compiler makes of it.
pub(super) fn asked(request: &str) -> Vec<String> {
    let lower = request.to_lowercase();
    let name = lower.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let bare = name.rsplit_once('.').map(|(start, _)| start);
    let names = [Some(name), bare].into_iter().flatten();
    names
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_is_found_under_every_name_an_import_can_use() {
        let finds = |request: &str, path: &str| {
            let offers = offered(path);
            asked(request).iter().any(|name| offers.contains(name))
        };
        for (request, path) in [
            ("foo", "src/foo.ts"),
            ("foo.js", "src/foo.ts"),
            ("foo.js", "src/foo.mts"),
            ("foo", "src/foo.native.js"),
            ("foo", "src/foo/index.tsx"),
            ("foo", "src/__mocks__/foo.js"),
            ("Foo", "src/foo.js"),
            ("foo.test.js", "src/foo.test.js"),
            ("data.json", "src/data.json"),
        ] {
            assert!(finds(request, path), "{request} in {path}");
        }
        assert!(
            !finds("foo", "src/foo.test.js"),
            "a test file beside its source"
        );
        assert!(!finds("foo", "src/bar.js"));
        assert!(asked("").is_empty() && asked("/").is_empty());
    }
}
