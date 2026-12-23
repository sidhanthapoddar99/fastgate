//! What one Rust source says of the files it brings in. Each look opens every source again, because
//! any of them can have changed, and takes in as many at once as it has threads for. The same text
//! always names the same files, so each text is worked out once in a process, however many looks and
//! targets ask.

use super::Source;
use fastgate_base::sync::lock;
use fastgate_reuse::rust::docs::{self, Named};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How many sources are read at once.
const THREADS: usize = 8;

/// What a source's text says.
pub(super) enum Said {
    /// No word that could bring in a file.
    Nothing,
    /// Such a word, first in this line, in text that does not lex.
    Unlexed(usize),
    Names(Named),
}

/// What a source says, or why it was not read.
pub(super) type Read = Result<Arc<Said>, &'static str>;

/// What each text said, by its digest.
static SAID: Mutex<BTreeMap<[u8; 32], Arc<Said>>> = Mutex::new(BTreeMap::new());

/// What each of `sources` inside `checkout` says, by its path as named and its real one. One whose
/// look panicked is left out, for the scan to look at in its turn.
pub(super) fn ahead<'s>(
    sources: impl Iterator<Item = &'s Source>,
    checkout: &Path,
) -> BTreeMap<(PathBuf, PathBuf), Read> {
    let inside: Vec<_> = sources
        .filter(|source| source.real.starts_with(checkout))
        .collect();
    let read = fastgate_base::parallel::ordered(&inside, THREADS, |source| {
        said(&source.named, &source.real)
    });
    let named = inside.into_iter().zip(read);
    named
        .filter_map(|(source, read)| Some(((source.named.clone(), source.real.clone()), read?)))
        .collect()
}

/// What the source `named` says, whose real path is `real`.
pub(super) fn said(named: &Path, real: &Path) -> Read {
    let text = text(named, real)?;
    if !docs::mentions(&text) {
        return Ok(Arc::new(Said::Nothing));
    }
    let key: [u8; 32] = Sha256::digest(&text).into();
    let known = lock(&SAID).get(&key).cloned();
    Ok(known.unwrap_or_else(|| {
        let said = Arc::new(work_out(&text));
        Arc::clone(lock(&SAID).entry(key).or_insert(said))
    }))
}

fn work_out(text: &str) -> Said {
    #[cfg(test)]
    lock(&tests::WORKED_OUT).push(text.to_owned());
    match docs::named(text) {
        Some(named) => Said::Names(named),
        None => Said::Unlexed(
            text.lines()
                .position(|line| line.contains("include"))
                .map_or(1, |at| at + 1),
        ),
    }
}

/// The text of the file `named`, whose real path is `real`. Either name can mark a credential file.
pub(super) fn text(named: &Path, real: &Path) -> Result<String, &'static str> {
    if fastgate_base::forbidden(named) || fastgate_base::forbidden(real) {
        return Err("is a credential file, which fastgate never opens");
    }
    std::fs::read_to_string(real).map_err(|_| "cannot be read")
}

#[cfg(test)]
pub(super) mod tests;
