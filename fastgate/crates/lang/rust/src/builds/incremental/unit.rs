//! Identify the incremental directory rustc will use. Only an existing
//! directory of this workspace may provide an estimate. Unknown layouts
//! stay on disk. Cargo's output hash is not rustc's stable crate ID.

use super::argument;
use rustc_stable_hash::{FromStableHash, SipHasher128Hash, StableSipHasher128};
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::path::Path;

const VERSION: &str = ".compiler";

pub(crate) fn record(dir: &Path, version: &str) -> Result<(), String> {
    let value = version
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("rustc "))
        .ok_or("unknown compiler identity")?;
    fastgate_base::fs::atomic::write_unflushed(&dir.join(VERSION), value.as_bytes())
        .map_err(|e| e.cause)
}

pub(super) fn key(dir: &Path, name: &str, words: &[OsString]) -> Option<(String, bool)> {
    let version = std::env::var("RUSTC_FORCE_RUSTC_VERSION")
        .ok()
        .or_else(|| std::fs::read_to_string(dir.join(VERSION)).ok())?;
    let executable = words.iter().any(|word| word == "--test")
        || argument(words, "--crate-type")?
            .to_str()?
            .split(',')
            .any(|kind| kind == "bin");
    let metadata = words
        .iter()
        .filter_map(|word| {
            word.to_str()?
                .trim_start_matches("-C")
                .strip_prefix("metadata=")
        })
        .collect();
    Some((folder(name, executable, metadata, &version), executable))
}

struct CrateId(u64);

impl FromStableHash for CrateId {
    type Hash = SipHasher128Hash;
    fn from(hash: Self::Hash) -> Self {
        Self(hash.0[0])
    }
}

fn folder(name: &str, executable: bool, mut metadata: Vec<&str>, version: &str) -> String {
    let mut hasher = StableSipHasher128::new();
    name.hash(&mut hasher);
    metadata.sort_unstable();
    metadata.dedup();
    hasher.write(b"metadata");
    for word in metadata {
        hasher.write_usize(word.len());
        hasher.write(word.as_bytes());
    }
    hasher.write(if executable { b"exe" } else { b"lib" });
    hasher.write(version.as_bytes());
    let CrateId(mut id) = hasher.finish();
    let mut digits = ['0'; 13];
    for digit in digits.iter_mut().rev() {
        *digit = char::from_digit((id % 36) as u32, 36).expect("base 36");
        id /= 36;
    }
    format!("{name}-{}", digits.into_iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_crates_library_and_harness_have_distinct_measured_units() {
        let version = "1.100.1 (20ddd0171 2026-11-25)";
        let unit = |exe| super::folder("app", exe, vec!["test"], version);
        assert_eq!(unit(false), "app-05k9snb0e2kkw");
        assert_eq!(unit(true), "app-30yqqn990zpqs");
    }
}
