//! Single-pass multi-pattern scan of test program bytes for generator inputs and non-test helper
//! executables, cached beside the hash index by `(program_digest, names_digest)`.

use aho_corasick::AhoCorasick;
use fastgate_reuse::program::Hash;
use sha2::{Digest, Sha256};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const CACHE_FILE: &str = "byte-names.json";
const MAX_CACHE_ENTRIES: usize = 10_000;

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
    ac: OnceCell<Option<AhoCorasick>>,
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
                ac: OnceCell::new(),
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
            ac: OnceCell::new(),
            cache: RefCell::new(cache),
            dirty: Cell::new(false),
        }
    }

    /// Returns `(checkout_rels, build_exe_rels)` whose file name stands in `program`'s bytes.
    pub(super) fn matched(
        &self,
        program: &Path,
        program_digest: Hash,
    ) -> Option<(Vec<String>, Vec<String>)> {
        if self.names.is_empty() {
            return Some((Vec::new(), Vec::new()));
        }
        let key = format!(
            "{}:{}",
            fastgate_base::hex::encode(program_digest),
            self.names_hex
        );
        let hits = if let Some(cached) = self.cache.borrow().get(&key) {
            cached.clone()
        } else {
            let found = self.scan_file(program)?;
            self.cache.borrow_mut().insert(key, found.clone());
            self.dirty.set(true);
            found
        };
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

    fn scan_file(&self, program: &Path) -> Option<Vec<String>> {
        let bytes = fs::read(program).ok()?;
        let ac = self
            .ac
            .get_or_init(|| AhoCorasick::new(&self.names).ok())
            .as_ref()?;
        let mut matched = BTreeSet::new();
        for hit in ac.find_overlapping_iter(&bytes) {
            matched.insert(hit.pattern().as_usize());
        }
        Some(matched.into_iter().map(|i| self.names[i].clone()).collect())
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

fn load_cache(hash_dir: &Path) -> BTreeMap<String, Vec<String>> {
    fs::read(hash_dir.join(CACHE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
