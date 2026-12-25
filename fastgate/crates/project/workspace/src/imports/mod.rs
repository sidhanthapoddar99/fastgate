//! Which source files each test file can reach, read from the text of the files.
//!
//! The caller gives the files, and a scan opens none; [`contents`] reads them. A scan begins at the
//! tests and asks for a file only when one of them reaches it. There is no parser: a rule may name a
//! file that the test never loads, and what it cannot resolve makes the test reach everything. Only
//! code files are named. A data file belongs to every test.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

pub mod graph;
pub mod js;
pub mod python;
mod read;
pub mod suite;
#[cfg(test)]
mod tests;

pub use graph::{Reach, Step, Why};
pub use read::contents;

/// Gives the bytes of a file by its path, or `None` when nobody can tell what is in it.
pub type Read<'a> = dyn Fn(&str) -> Option<Vec<u8>> + 'a;

/// One checkout, or the part of it that a target sees. Paths are relative to the root with `/`.
#[derive(Default)]
pub struct Sources<'a> {
    /// Every file that Git tracks or would add. It has bytes when [`python::reads`] or
    /// [`js::reads`] asks for them, and a code file without bytes makes its readers reach everything.
    pub files: BTreeMap<String, Option<&'a [u8]>>,
    /// Reads one of `files` that has no bytes there, for a caller that has not read them all.
    pub read: Option<&'a Read<'a>>,
    /// Links between places in the checkout: the link's path and the path it leads to.
    pub links: BTreeMap<String, String>,
    pub tests: BTreeSet<String>,
    /// Files that every test loads and no test names, such as a config given on the command line.
    pub always: BTreeSet<String>,
}

impl Sources<'_> {
    fn bytes(&self, path: &str) -> Option<Cow<'_, [u8]>> {
        match self.files.get(path)? {
            Some(bytes) => Some(Cow::Borrowed(bytes)),
            None => self.read.and_then(|read| read(path)).map(Cow::Owned),
        }
    }
}

/// The files by number, in the order of their paths, so a folder is a range.
pub(crate) struct Paths {
    names: Vec<String>,
    /// Every tail of a file's or a folder's path, such as `b/c.py` and `c.py` for `a/b/c.py`.
    tails: HashMap<String, Vec<Range<usize>>>,
    links: Vec<(String, String)>,
}

impl Paths {
    fn new(sources: &Sources<'_>) -> Self {
        let names: Vec<String> = sources.files.keys().cloned().collect();
        let mut folders: BTreeMap<&str, Range<usize>> = BTreeMap::new();
        for (at, name) in names.iter().enumerate() {
            for (cut, _) in name.match_indices('/') {
                folders.entry(&name[..cut]).or_insert(at..at).end = at + 1;
            }
            folders.insert(name, at..at + 1);
        }
        let links: Vec<_> = sources.links.clone().into_iter().collect();
        let linked = links.iter().flat_map(|(link, target)| {
            let below = move |path: &str| Some(format!("{link}{}", below(path, target)?));
            folders
                .iter()
                .filter_map(move |(path, range)| Some((below(path)?, range)))
        });
        let own = folders
            .iter()
            .map(|(path, range)| ((*path).to_owned(), range));
        let mut tails: HashMap<String, Vec<Range<usize>>> =
            HashMap::with_capacity(names.len().saturating_mul(3));
        for (path, range) in own.chain(linked) {
            for tail in tails_of(&path) {
                tails
                    .entry(tail.to_owned())
                    .or_default()
                    .push(range.clone());
            }
        }
        Self {
            names,
            tails,
            links,
        }
    }

    /// The file at exactly this path, also when the path leads through a link.
    fn at(&self, path: &str) -> Option<usize> {
        let find = |path: &str| {
            self.names
                .binary_search_by(|name| name.as_str().cmp(path))
                .ok()
        };
        let mut links = self.links.iter();
        find(path)
            .or_else(|| links.find_map(|(link, to)| find(&format!("{to}{}", below(path, link)?))))
    }

    /// Whether any listed file or folder ends with `tail`.
    fn has_ending(&self, tail: &str) -> bool {
        self.tails.contains_key(tail)
    }

    /// Everything whose path is or ends with `tail`: files, and all files of folders.
    fn ending(&self, tail: &str) -> impl Iterator<Item = usize> + '_ {
        self.tails
            .get(tail)
            .into_iter()
            .flatten()
            .flat_map(Clone::clone)
    }

    /// Whether a listed file or folder has this path.
    fn holds(&self, path: &str) -> bool {
        self.at(path).is_some()
            || self
                .ending(path)
                .any(|at| below(&self.names[at], path).is_some())
    }

    /// All paths that lead to a file: its own, and one for each link above it.
    fn aliases(&self, file: usize) -> Vec<String> {
        let name = &self.names[file];
        let linked = self.links.iter();
        let linked = linked.filter_map(|(link, to)| Some(format!("{link}{}", below(name, to)?)));
        std::iter::once(name.clone()).chain(linked).collect()
    }
}

/// The end of `path` after `top`, when it is `top` or stands in it.
fn below<'a>(path: &'a str, top: &str) -> Option<&'a str> {
    path.strip_prefix(top)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn tails_of(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once(path).chain(path.match_indices('/').map(|(cut, _)| &path[cut + 1..]))
}

/// The folder a path stands in, or an empty string for the root.
pub(crate) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// A folder and every folder above it, the root last.
pub(crate) fn upward(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |path| (!path.is_empty()).then(|| folder(path)))
}

/// `folder` and `path` as one path without `.` and `..`, or nothing when it leaves the root.
pub(crate) fn join(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Every text on a line that stands between two equal quotes, with the place of the first one.
///
/// Which quote opens and which closes is not decided, so the text between two strings is there
/// too. That is how no string is ever missed, whatever stood before it.
pub(crate) fn quoted<'a>(
    line: &'a str,
    quotes: &'static str,
) -> impl Iterator<Item = (usize, &'a str)> {
    quotes.chars().flat_map(move |quote| {
        let mut last = None;
        line.match_indices(quote).filter_map(move |(at, _)| {
            let from = last.replace(at)? + 1;
            Some((from - 1, &line[from..at]))
        })
    })
}

/// Whether the code at `at` follows no letter, digit or `_`, so it starts a word.
pub(crate) fn starts_word(text: &str, at: usize) -> bool {
    !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
}

/// Whether one of `names` is called in the text, as in `os.walk(`.
pub(crate) fn calls(text: &str, names: &[&str]) -> bool {
    if !text.as_bytes().contains(&b'(') {
        return false;
    }
    names.iter().any(|name| {
        let mut places = text.match_indices(name);
        places.any(|(at, _)| starts_word(text, at) && text[at + name.len()..].starts_with('('))
    })
}

/// Each line with its number and the place where it starts.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut next = 0;
    text.split_inclusive('\n')
        .enumerate()
        .map(move |(index, line)| {
            let start = next;
            next += line.len();
            (index + 1, start, line.trim_end_matches(['\n', '\r']))
        })
}

/// Whether one of the folders above the file has one of these names.
fn within(path: &str, names: &[&str]) -> bool {
    folder(path).split('/').any(|part| names.contains(&part))
}

/// Files whose rules are stricter because only tests load them: the tests, what stands beside one,
/// and what stands in a folder that is named for tests.
pub(crate) fn test_side(sources: &Sources<'_>, names: &[&str]) -> BTreeSet<String> {
    let beside: BTreeSet<&str> = sources.tests.iter().map(|test| folder(test)).collect();
    let side = |path: &&String| beside.contains(folder(path)) || within(path, names);
    sources
        .files
        .keys()
        .filter(side)
        .chain(&sources.tests)
        .cloned()
        .collect()
}
