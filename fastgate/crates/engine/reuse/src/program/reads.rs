//! What a program reads in the checkout, as the reads table promises it.

use super::{Hash, Hasher};
use crate::table::{Entry, Globs, Section, Selector};
use sha2::{Digest, Sha256};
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
    (files, links): (&[String], &[String]),
    hash: Hasher<'_>,
) -> Option<Result<Hash, String>> {
    let own = |entry: &&Entry| match &entry.program {
        Selector::Every => true,
        Selector::Package(name) => name == program,
        Selector::Program { .. } => false,
    };
    let entries: Vec<&Entry> = section.entries().iter().filter(own).collect();
    (!entries.is_empty()).then(|| digest(&entries, root, (files, links), hash))
}

fn digest(
    entries: &[&Entry],
    root: &Path,
    (files, links): (&[String], &[String]),
    hash: Hasher<'_>,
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
    let mut sorted: Vec<&String> = files.iter().chain(links).collect();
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
