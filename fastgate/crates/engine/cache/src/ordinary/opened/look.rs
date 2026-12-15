//! What stands for each thing that a record names, as the checkout is now.
//!
//! A record that every checkout shares counts what Git lists: a file that Git does not list counts
//! only when the key of the target holds it, and a folder by the names that Git lists in it,
//! because what else lies there differs between checkouts. A record of one checkout counts what
//! the disk holds, a file that Git does not list by its revision, also outside the checkout.

use super::Configures;
use crate::declared::Whole;
use crate::files::{Files, Kind, State, Thing};
use crate::key::feed;
use crate::ordinary::VerdictKey;
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The checkout as one run finds it.
pub struct Look<'a> {
    files: &'a Files,
    /// The key that answers for files that Git does not list, in a shared record.
    whole: Option<&'a Whole>,
    /// Each name that an import can give, with the digest of the files that could answer.
    names: OnceCell<BTreeMap<String, String>>,
}

impl<'a> Look<'a> {
    /// For a record that every checkout of the project shares.
    pub fn shared(whole: &'a Whole) -> Self {
        Self::new(whole.listed(), Some(whole))
    }

    /// For a record of the checkout of `files` alone.
    pub fn local(files: &'a Files) -> Self {
        Self::new(files, None)
    }

    fn new(files: &'a Files, whole: Option<&'a Whole>) -> Self {
        Self {
            files,
            whole,
            names: OnceCell::new(),
        }
    }

    pub fn root(&self) -> &Path {
        self.files.root()
    }

    /// What stands for `thing`, or `None` where nothing can.
    pub fn state(&self, thing: &Thing) -> Option<State> {
        let full = self.files.root().join(thing.path());
        match thing {
            Thing::Path(text) => match self.whole {
                Some(whole) => self.file(whole, text),
                None => self.files.path_state(&full),
            },
            Thing::Names(text) | Thing::Tree(text) if self.unlisted(text) => None,
            Thing::Names(text) if self.whole.is_some() => {
                let below = self.files.below(text);
                let first = below.map(|path| path.split('/').next().unwrap_or(path));
                Some(State::fixed(&digest(first.collect::<BTreeSet<_>>())))
            }
            Thing::Names(_) => self.files.names_state(&full),
            Thing::Tree(text) => Some(State::fixed(&digest(self.files.below(text)))),
            Thing::Name(text) => {
                let names = self.names.get_or_init(|| names(self.files.below("")));
                Some(State::fixed(names.get(text).map_or("none", String::as_str)))
            }
        }
    }

    fn file(&self, whole: &Whole, text: &str) -> Option<State> {
        let path = Path::new(text);
        let there = self.files.file(path);
        if let Some(there) = there.filter(|there| there.kind != Kind::Absent) {
            let run = if there.executable { "x" } else { "" };
            return Some(State::fixed(&format!(
                "c{}{run}",
                hex::encode(there.digest)
            )));
        }
        if self.files.below(text).next().is_some() {
            return Some(State::folder());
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
            true => Some(State::missing()),
            false => whole
                .answers_for(&full)
                .then(|| State::fixed("held by the key")),
        }
    }

    /// Whether a shared record finds a folder at `text` in which Git lists nothing, and that no key
    /// holds.
    fn unlisted(&self, text: &str) -> bool {
        let Some(whole) = self.whole else {
            return false;
        };
        let full = self.files.root().join(text);
        let listed = text.is_empty() || self.files.below(text).next().is_some();
        !listed && full.exists() && !whole.answers_for(&full)
    }

    /// What counts for every test of a shared record, whatever it opens: the target's key but for
    /// the checkout's files, and of those the ones that configure tools or lead to other places.
    pub fn base(&self, key: &VerdictKey, configures: &Configures<'_>) -> String {
        let mut hash = Sha256::new();
        for (name, value) in key.parts.iter().filter(|(name, _)| *name != "files") {
            feed(&mut hash, name.as_bytes(), value.as_bytes());
        }
        hash.update(self.configs(configures));
        hex::encode(hash.finalize())
    }

    /// The digest of every file that configures a tool, and of every link.
    fn configs(&self, configures: &Configures<'_>) -> [u8; 32] {
        self.files.digest(&|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_none_or(configures)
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

/// The names that a new file could have to answer an import of `request`, each as a
/// [`Thing::Name`]. Its ending counts for nothing, because a file can answer to the name of what a
/// compiler makes of it.
pub fn asked(request: &str) -> BTreeSet<Thing> {
    let lower = request.to_lowercase();
    let name = lower.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let bare = name.rsplit_once('.').map(|(start, _)| start);
    let names = [Some(name), bare].into_iter().flatten();
    names
        .filter(|name| !name.is_empty())
        .map(|name| Thing::Name(name.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_is_found_under_every_name_an_import_can_use() {
        let finds = |request: &str, path: &str| {
            let offers = offered(path);
            asked(request)
                .iter()
                .any(|name| offers.iter().any(|offer| offer == name.path()))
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
