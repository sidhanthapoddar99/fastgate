//! Single-pass multi-pattern scan of test program bytes for generator inputs and non-test helper
//! executables, cached beside the hash index by `(program_digest, names_digest)`.

use aho_corasick::AhoCorasick;
use fastgate_base::parallel;
use fastgate_reuse::program::Hash;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

const CACHE_FILE: &str = "byte-names.json";
const MAX_CACHE_ENTRIES: usize = 10_000;
/// How much of a program is held at a time, because one with debug data can be larger than the
/// memory of the run. A file name is far shorter.
pub(super) const PIECE: usize = 256 << 10;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Candidate {
    Checkout(String),
    BuildExe(String),
}

/// Scans program binaries in one Aho-Corasick pass for candidate file names, caching results by
/// `(program_digest, names_digest)` in `hash_dir/byte-names.json`. Does nothing when no candidate
/// names exist.
pub(super) struct ByteScanner {
    by_name: BTreeMap<String, Vec<Candidate>>,
    names: Vec<String>,
    names_hex: String,
    cache: RefCell<BTreeMap<String, Vec<String>>>,
    dirty: Cell<bool>,
}

impl ByteScanner {
    pub(super) fn new(
        hash_dir: &Path,
        checkout_inputs: impl IntoIterator<Item = String>,
        helper_exes: &[(String, String)],
    ) -> Self {
        let mut by_name: BTreeMap<String, BTreeSet<Candidate>> = BTreeMap::new();
        for rel in checkout_inputs {
            if let Some(name) = Path::new(&rel).file_name().and_then(|n| n.to_str())
                && !name.is_empty()
            {
                by_name
                    .entry(name.to_owned())
                    .or_default()
                    .insert(Candidate::Checkout(rel));
            }
        }
        for (name, rel) in helper_exes {
            if !name.is_empty() {
                by_name
                    .entry(name.clone())
                    .or_default()
                    .insert(Candidate::BuildExe(rel.clone()));
            }
        }
        let by_name: BTreeMap<String, Vec<Candidate>> = by_name
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();
        let names: Vec<String> = by_name.keys().cloned().collect();
        if names.is_empty() {
            return Self {
                by_name,
                names,
                names_hex: String::new(),
                cache: RefCell::new(BTreeMap::new()),
                dirty: Cell::new(false),
            };
        }
        let mut hasher = Sha256::new();
        for name in &names {
            hasher.update(name.as_bytes());
            hasher.update([0u8]);
        }
        let names_digest: Hash = hasher.finalize().into();
        let names_hex = fastgate_base::hex::encode(names_digest);
        let cache = load_cache(hash_dir);
        Self {
            by_name,
            names,
            names_hex,
            cache: RefCell::new(cache),
            dirty: Cell::new(false),
        }
    }

    /// Reads each of `programs` that no earlier look knows by its digest, `width` at a time.
    pub(super) fn look<'a>(
        &self,
        programs: impl IntoIterator<Item = (Hash, &'a Path)>,
        width: usize,
    ) {
        if self.names.is_empty() {
            return;
        }
        let programs: BTreeMap<String, &Path> = programs
            .into_iter()
            .map(|(digest, path)| (self.key(digest), path))
            .filter(|(key, _)| !self.cache.borrow().contains_key(key))
            .collect();
        if programs.is_empty() {
            return;
        }
        let Ok(names) = AhoCorasick::new(&self.names) else {
            return;
        };
        let programs: Vec<(String, &Path)> = programs.into_iter().collect();
        let done = parallel::ordered(&programs, width, |(_, path)| names_in(&names, path).ok());
        for ((key, _), done) in programs.into_iter().zip(done) {
            if let Some(found) = done.flatten() {
                let found = found.into_iter().map(|at| self.names[at].clone()).collect();
                self.cache.borrow_mut().insert(key, found);
                self.dirty.set(true);
            }
        }
    }

    fn key(&self, program: Hash) -> String {
        format!("{}:{}", fastgate_base::hex::encode(program), self.names_hex)
    }

    /// Returns `(checkout_rels, build_exe_rels)` whose file name stands in the bytes of the program
    /// with this digest. `None` when [`Self::look`] could not read it.
    pub(super) fn matched(&self, program: Hash) -> Option<(Vec<String>, Vec<String>)> {
        if self.names.is_empty() {
            return Some((Vec::new(), Vec::new()));
        }
        let hits = self.cache.borrow().get(&self.key(program))?.clone();
        let mut checkout = BTreeSet::new();
        let mut exes = BTreeSet::new();
        for name in hits {
            if let Some(candidates) = self.by_name.get(&name) {
                for candidate in candidates {
                    match candidate {
                        Candidate::Checkout(rel) => {
                            checkout.insert(rel.clone());
                        }
                        Candidate::BuildExe(rel) => {
                            exes.insert(rel.clone());
                        }
                    }
                }
            }
        }
        Some((checkout.into_iter().collect(), exes.into_iter().collect()))
    }

    /// Persists newly scanned entries beside the hash index. A lost cache only costs a rescan.
    pub(super) fn save(&self, hash_dir: &Path) {
        if !self.dirty.get() {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        if cache.len() > MAX_CACHE_ENTRIES {
            let suffix = format!(":{}", self.names_hex);
            cache.retain(|k, _| k.ends_with(&suffix));
        }
        if let Ok(text) = serde_json::to_vec(&*cache) {
            let _ = fastgate_base::fs::atomic::write_unflushed(&hash_dir.join(CACHE_FILE), &text);
        }
    }
}

/// Which of `names`, by their place in the list, stand in the file at `path`. The end of each piece
/// is looked at again with the next one, so a name that lies across both is found.
fn names_in(names: &AhoCorasick, path: &Path) -> io::Result<BTreeSet<usize>> {
    let mut file = File::open(path)?;
    let mut piece = vec![0; PIECE];
    let again = names.max_pattern_len().saturating_sub(1);
    let (mut held, mut found) = (0, BTreeSet::new());
    loop {
        let end = match file.read(&mut piece[held..])? {
            0 => return Ok(found),
            read => held + read,
        };
        let hits = names.find_overlapping_iter(&piece[..end]);
        found.extend(hits.map(|hit| hit.pattern().as_usize()));
        held = again.min(end);
        piece.copy_within(end - held..end, 0);
    }
}

fn load_cache(hash_dir: &Path) -> BTreeMap<String, Vec<String>> {
    fs::read(hash_dir.join(CACHE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
