//! What a program reads in the checkout, as the reads table promises it.

use super::{Hash, Hasher};
use crate::table::{Entry, Globs, Section, Selector};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;

/// The digest of what `program` reads in the checkout at `root`, as `section` promises: the
/// content of each file its entries' globs match, whether something is at each path they look at,
/// and the name of every other file. `files` and `links` are every file and every link below
/// `root`, relative, with `/` between parts. `None` when no entry speaks for the program, its own
/// or `"*"`, so the project has not vouched for what it reads; an error when the promise cannot be
/// followed.
pub fn checkout(
    section: &Section,
    program: &str,
    root: &Path,
    files: (&[String], &[String]),
    hash: Hasher<'_>,
) -> Option<Result<Hash, String>> {
    Reads::new(section, root, files, hash).of(program)
}

/// What each program reads in one checkout, as [`checkout`] gives it. The digest rests only on the
/// entries that speak for a program, so it is worked out once for each set of them: every program
/// that only `"*"` speaks for shares one, and the checkout's files are matched and hashed once.
pub struct Reads<'a> {
    section: &'a Section,
    root: &'a Path,
    files: (&'a [String], &'a [String]),
    hash: Hasher<'a>,
    beside: Vec<String>,
    known: RefCell<BTreeMap<Vec<usize>, Result<Hash, String>>>,
}

impl<'a> Reads<'a> {
    pub fn new(
        section: &'a Section,
        root: &'a Path,
        files: (&'a [String], &'a [String]),
        hash: Hasher<'a>,
    ) -> Self {
        Self {
            section,
            root,
            files,
            hash,
            beside: Vec::new(),
            known: RefCell::new(BTreeMap::new()),
        }
    }

    /// These reads without the name of any file at or below the paths `beside`, where something
    /// else tells what a program opens. A file there that an entry's globs match still counts.
    pub fn beside(mut self, beside: Vec<String>) -> Self {
        self.beside = beside;
        self
    }

    /// The digest of what `program` reads, as [`checkout`] gives it.
    pub fn of(&self, program: &str) -> Option<Result<Hash, String>> {
        let own = |entry: &Entry| match &entry.program {
            Selector::Every => true,
            Selector::Package(name) => name == program,
            Selector::Program { .. } => false,
        };
        let all = self.section.entries();
        let speak: Vec<usize> = (0..all.len()).filter(|at| own(&all[*at])).collect();
        if speak.is_empty() {
            return None;
        }
        if let Some(known) = self.known.borrow().get(&speak) {
            return Some(known.clone());
        }
        let entries: Vec<&Entry> = speak.iter().map(|at| &all[*at]).collect();
        let found = digest(&entries, self.root, self.files, (&self.beside, self.hash));
        self.known.borrow_mut().insert(speak, found.clone());
        Some(found)
    }
}

fn digest(
    entries: &[&Entry],
    root: &Path,
    (files, links): (&[String], &[String]),
    (beside, hash): (&[String], Hasher<'_>),
) -> Result<Hash, String> {
    let globs: Vec<&String> = entries.iter().flat_map(|entry| &entry.reads).collect();
    let globs = Globs::new(&globs)?;
    // A link is recorded, not what it leads to, so a promise that reaches one cannot be followed.
    if let Some(link) = links.iter().find(|link| globs.reaches(link)) {
        return Err(format!(
            "`{link}` is a link where the reads table's globs reach"
        ));
    }
    let mut looks: Vec<&str> = entries
        .iter()
        .flat_map(|entry| &entry.looks)
        .map(String::as_str)
        .collect();
    looks.sort_unstable();
    looks.dedup();
    let looked = crate::whole::looked(root, &looks)
        .ok_or_else(|| "a path the reads table looks at is a link or cannot be read".to_owned())?;
    let mut sum = Sha256::new();
    let mut word = |bytes: &[u8]| {
        sum.update((bytes.len() as u64).to_le_bytes());
        sum.update(bytes);
    };
    for entry in entries {
        word(entry.program.to_string().as_bytes());
        entry.reads.iter().for_each(|glob| word(glob.as_bytes()));
        entry.looks.iter().for_each(|path| word(path.as_bytes()));
    }
    word(looked.as_bytes());
    let below = |path: &str, entry: &String| {
        let rest = path.strip_prefix(entry.as_str());
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let counts =
        |path: &&String| globs.matches(path) || !beside.iter().any(|entry| below(path, entry));
    let mut sorted: Vec<&String> = files.iter().filter(counts).chain(links).collect();
    sorted.sort_unstable();
    for path in sorted {
        word(path.as_bytes());
        if globs.matches(path) {
            let content =
                hash(&root.join(path)).ok_or_else(|| format!("`{path}` cannot be read"))?;
            word(&content);
        }
    }
    Ok(sum.finalize().into())
}
