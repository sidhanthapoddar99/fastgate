//! The reads table, `.fastgate/reads.toml`: what each test program reads when it runs, beyond its
//! own package's folder. One section per language, one entry per program:
//!
//! ```toml
//! [rust]
//! "mdtest" = ["crates/linter/resources/**"]
//! "cli --test integration" = { reads = ["docs/**"], looks = [".git", "pyproject.toml"] }
//! "*" = { looks = [".insta.yaml"] }
//! ```
//!
//! `reads` count by content, `looks` only by whether something is there. In `[cmake]`, the entry
//! `"(configure)"` names what the programs a configure starts in the checkout read, such as a
//! script that generates sources; no CMake target can have that name.
//! The table is the one
//! promise this crate relies on: a file a program reads and the table leaves out can change without
//! the program running again. So a table that cannot be read is an error, never an empty table.

mod disk;
mod selector;

use fastgate_diag::{Diagnostic, Location, codes::select::READS_TABLE_BAD};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use disk::on_disk;
pub use selector::Selector;

/// Where the table lives, relative to the project's folder.
pub const FILE: &str = ".fastgate/reads.toml";

/// The main file of a project whose groups of tests say themselves what they read. The table beside
/// it is left over.
const GROUPS_SAY: &str = ".fastgate/fastgate.yaml";

/// The longest table read: far above any real one, and small enough to read at every run.
const MAX_BYTES: usize = 1024 * 1024;

/// The name of the `[cmake]` entry for what the programs a configure starts read.
pub const CONFIGURE: &str = "(configure)";

/// A glob that names every file, for a program whose reads nobody can list.
pub const EVERYTHING: &str = "**";

/// The languages with a reads table section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Language {
    Rust,
    Go,
    Cmake,
    Dotnet,
    Python,
    Web,
}

impl Language {
    pub const ALL: [Self; 6] = [
        Self::Rust,
        Self::Go,
        Self::Cmake,
        Self::Dotnet,
        Self::Python,
        Self::Web,
    ];

    /// The section's name in the table.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Cmake => "cmake",
            Self::Dotnet => "dotnet",
            Self::Python => "python",
            Self::Web => "web",
        }
    }
}

/// The whole table, by language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    sections: BTreeMap<Language, Section>,
}

/// One language's entries, in the order the file gives them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    entries: Vec<Entry>,
}

/// What one program, or every program it selects, reads and looks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub program: Selector,
    /// Globs relative to the project's folder.
    pub reads: Vec<String>,
    /// Paths relative to the project's folder.
    pub looks: Vec<String>,
    /// Where the entry is written, for a message about it.
    pub source: Location,
}

impl Table {
    /// The table of the project at `root`, `None` when it has none.
    pub fn load(root: &Path) -> Result<Option<Self>, Vec<Diagnostic>> {
        if root.join(GROUPS_SAY).is_file() {
            return Ok(None);
        }
        let path = root.join(FILE);
        let fault = |cause: String| vec![bad(&path, None, cause)];
        let bytes = match fastgate_base::fs::regular::read(&path, MAX_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(why) => return Err(fault(format!("it could not be read: {why:?}"))),
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| fault("it is not UTF-8".into()))?;
        Self::parse(text, &path).map(Some)
    }

    /// The table that `text`, the file at `path`, holds.
    pub fn parse(text: &str, path: &Path) -> Result<Self, Vec<Diagnostic>> {
        let document: toml::Table =
            toml::from_str(text).map_err(|why| vec![bad(path, None, why.message().to_owned())])?;
        let mut faults = Vec::new();
        let mut sections = BTreeMap::new();
        for (name, value) in &document {
            let Some(language) = Language::ALL.into_iter().find(|it| it.name() == name) else {
                let known = Language::ALL.map(Language::name).join("`, `");
                let cause = format!("`{name}` is no language; the sections are `{known}`");
                faults.push(bad(path, Some(name), cause));
                continue;
            };
            let Some(entries) = value.as_table() else {
                faults.push(bad(
                    path,
                    Some(name),
                    "a section is a table of programs".into(),
                ));
                continue;
            };
            let section = entries
                .iter()
                .filter_map(|(key, value)| entry(path, language, key, value, &mut faults))
                .collect();
            sections.insert(language, Section { entries: section });
        }
        faults.is_empty().then_some(Self { sections }).ok_or(faults)
    }

    /// The section of `language`, when the table has one.
    pub fn section(&self, language: Language) -> Option<&Section> {
        self.sections.get(&language)
    }

    /// An error for each `reads` glob that matches none of the `tracked` files, relative to the
    /// project's folder at `root`, or files there that Git ignores, such as build output that a
    /// test reads. The files may have moved, and their readers then read files that the table does
    /// not name.
    pub fn unmatched(&self, root: &Path, tracked: &[String]) -> Vec<Diagnostic> {
        // The index lists a submodule as one path, a folder on disk, and none of its files.
        let submodules: Vec<&String> = tracked
            .iter()
            .filter(|path| root.join(path).is_dir())
            .collect();
        let into_submodule = |glob: &str| {
            Globs::new(&[glob]).is_ok_and(|globs| submodules.iter().any(|sub| globs.reaches(sub)))
        };
        let entries = self.sections.values().flat_map(|section| &section.entries);
        let globs = entries.flat_map(|entry| entry.reads.iter().map(move |glob| (entry, glob)));
        globs
            .filter(|(_, glob)| {
                !matches_any(glob, tracked) && !into_submodule(glob) && !on_disk(root, glob)
            })
            .map(|(entry, glob)| {
                let cause = format!("`{FILE}`: the glob `{glob}` matches no file");
                Diagnostic::error(&READS_TABLE_BAD, cause).at(entry.source.clone())
            })
            .collect()
    }
}

/// Whether `glob`, or every file below the folder it names, matches one of `paths`.
fn matches_any(glob: &str, paths: &[String]) -> bool {
    Globs::new(&[glob]).is_ok_and(|globs| paths.iter().any(|path| globs.matches(path)))
}

/// The files that `reads` globs name: each file a glob matches, and each file below a folder a
/// glob names.
pub struct Globs {
    matchers: Vec<globset::GlobMatcher>,
    /// The part of each glob before its first sign, which every path it matches starts with.
    fixed: Vec<String>,
}

impl Globs {
    pub fn new(globs: &[impl AsRef<str>]) -> Result<Self, String> {
        let mut matchers = Vec::new();
        let mut fixed = Vec::new();
        for glob in globs {
            let glob = glob.as_ref();
            let end = glob.find(['*', '?', '[', '{', '\\']).unwrap_or(glob.len());
            fixed.push(glob[..end].to_owned());
            let below = format!("{}/**", glob.trim_end_matches('/'));
            for pattern in [glob, below.as_str()] {
                let compiled = fastgate_base::glob::path(pattern)
                    .map_err(|why| format!("`{glob}` is no glob: {why}"))?;
                matchers.push(compiled.compile_matcher());
            }
        }
        Ok(Self { matchers, fixed })
    }

    /// Whether a glob may match `path` or a path below it, relative as in [`Globs::matches`].
    /// It may answer yes for a path no glob matches, never no for one a glob does.
    pub fn reaches(&self, path: &str) -> bool {
        let folder = format!("{path}/");
        self.matches(path)
            || self
                .fixed
                .iter()
                .any(|fixed| fixed.starts_with(&folder) || folder.starts_with(fixed.as_str()))
    }

    /// Whether `path`, relative to the project's folder with `/` between its parts, is named.
    pub fn matches(&self, path: &str) -> bool {
        self.matchers.iter().any(|glob| glob.is_match(path))
    }
}

impl Section {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The `[cmake]` entry for what the programs a configure starts read, when the table has one.
    pub fn configure(&self) -> Option<&Entry> {
        let name = Selector::Package(CONFIGURE.to_owned());
        self.entries.iter().find(|entry| entry.program == name)
    }

    /// Every glob that any program reads.
    pub fn reads(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .flat_map(|entry| &entry.reads)
            .map(String::as_str)
    }

    /// Every path that any program looks for.
    pub fn looks(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .flat_map(|entry| &entry.looks)
            .map(String::as_str)
    }

    /// A digest of what the section says, apart from where it says it.
    pub fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for entry in &self.entries {
            let words = [entry.program.to_string()].into_iter();
            let words = words.chain(entry.reads.iter().map(|glob| format!("reads {glob}")));
            for word in words.chain(entry.looks.iter().map(|path| format!("looks {path}"))) {
                hash.update((word.len() as u64).to_le_bytes());
                hash.update(word.as_bytes());
            }
        }
        hash.finalize().into()
    }
}

/// One entry, or `None` with its faults added.
fn entry(
    path: &Path,
    language: Language,
    key: &str,
    value: &toml::Value,
    faults: &mut Vec<Diagnostic>,
) -> Option<Entry> {
    let place = format!("{}.\"{key}\"", language.name());
    let mut fault = |cause: String| faults.push(bad(path, Some(&place), cause));
    let program = Selector::parse(language, key).map_err(&mut fault).ok()?;
    let (reads, looks) = match value {
        toml::Value::Array(_) => (Some(value), None),
        toml::Value::Table(table) => {
            if let Some(other) = table
                .keys()
                .find(|key| !["reads", "looks"].contains(&key.as_str()))
            {
                fault(format!(
                    "`{other}` is no key of an entry; write `reads` and `looks`"
                ));
                return None;
            }
            (table.get("reads"), table.get("looks"))
        }
        _ => {
            fault("an entry is a list of globs, or a table with `reads` and `looks`".into());
            return None;
        }
    };
    let mut reads = words(reads, "reads", glob);
    let looks = words(looks, "looks", look);
    if language == Language::Cmake && key == CONFIGURE {
        reads = reads.and_then(outside_git);
    }
    // An entry that names nothing is the promise that its program reads only its own folder,
    // which a package whose build reads files on its own has to write down.
    match (reads, looks) {
        (Ok(reads), Ok(looks)) => Some(Entry {
            program,
            reads,
            looks,
            source: Location::file(path).key(place.clone()),
        }),
        (Err(why), _) | (_, Err(why)) => {
            fault(why);
            None
        }
    }
}

/// The strings of a list, each one that `check` accepts, empty when the list is absent.
fn words(
    value: Option<&toml::Value>,
    name: &str,
    check: fn(&str) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or(format!("`{name}` is a list of strings"))?;
    let strings = list.iter().map(|word| word.as_str().map(str::to_owned));
    let strings = strings
        .collect::<Option<Vec<_>>>()
        .ok_or(format!("`{name}` is a list of strings"))?;
    strings.iter().try_for_each(|word| check(word))?;
    Ok(strings)
}

/// A glob in the one path dialect, relative to the project's folder and staying inside it.
fn glob(text: &str) -> Result<(), String> {
    inside(text)?;
    fastgate_base::glob::path(text)
        .map(drop)
        .map_err(|why| format!("`{text}` is no glob: {why}"))
}

/// The configure entry's globs, unless one names `.git`: fastgate never walks there, so it could
/// not see an edit the glob promises to count.
fn outside_git(globs: Vec<String>) -> Result<Vec<String>, String> {
    match globs
        .iter()
        .find(|glob| glob.split('/').any(|part| part == ".git"))
    {
        Some(glob) => Err(format!(
            "`{glob}` names `.git`, where fastgate counts no file; name a file a configure \
             program reads elsewhere, or look at `.git` with `looks`"
        )),
        None => Ok(globs),
    }
}

/// A path to look for: a plain path, relative to the project's folder and staying inside it.
fn look(text: &str) -> Result<(), String> {
    inside(text)?;
    if text.contains(['*', '?', '[', ']', '{', '}']) {
        return Err(format!("`{text}` is a glob; `looks` names plain paths"));
    }
    Ok(())
}

fn inside(text: &str) -> Result<(), String> {
    let path = PathBuf::from(text);
    let outside = text.is_empty()
        || text.starts_with("./")
        || path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)));
    if outside {
        return Err(format!(
            "`{text}` does not name a place below the project's folder; write it relative to the \
             folder, without `./` or `..`"
        ));
    }
    Ok(())
}

fn bad(path: &Path, key: Option<&str>, cause: String) -> Diagnostic {
    let location = Location::file(path);
    let location = match key {
        Some(key) => location.key(key),
        None => location,
    };
    Diagnostic::error(&READS_TABLE_BAD, format!("`{FILE}`: {cause}")).at(location)
}

#[cfg(test)]
mod tests;
