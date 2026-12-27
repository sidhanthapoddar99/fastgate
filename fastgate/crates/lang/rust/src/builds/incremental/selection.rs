//! A crate's library and tests share a rustc name. Reserve them together, starting
//! with the largest names that fit, regardless of which compiler starts first.

use super::{Seeds, namespace_key};
use fastgate_base::fs::{atomic, regular, size};
use fastgate_queue::builds::Cache;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

type Sizes = BTreeMap<PathBuf, u64>;
const INDEX_LIMIT: usize = 1024 * 1024;

pub(super) fn reserve(seeds: Seeds, cache: &mut Cache) -> io::Result<Option<BTreeSet<PathBuf>>> {
    let mut costs = Sizes::new();
    for (workspace, source) in seeds.0 {
        let key = namespace_key(&workspace, &source);
        let dir = cache.directory().join(key);
        costs.extend(sizes(&dir, &source)?);
    }
    let total = costs.values().copied().fold(0u64, u64::saturating_add);
    cache.reserve_for_load(total)?;
    let mut left = cache.growth() / 2;
    if left >= total {
        return Ok(None);
    }
    let before = costs.len();
    costs.retain(|path, _| !path.is_dir());
    let kept = before > costs.len();
    let picked = largest(costs, &mut left);
    if picked.is_empty() && !kept {
        return Err(io::Error::other("no whole crate fits in the spare memory"));
    }
    Ok(Some(picked))
}

fn largest(costs: Sizes, left: &mut u64) -> BTreeSet<PathBuf> {
    let mut ordered = costs.into_iter().collect::<Vec<_>>();
    ordered.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    let mut chosen = BTreeSet::new();
    for (dir, amount) in ordered {
        if amount <= *left {
            *left -= amount;
            chosen.insert(dir);
        }
    }
    chosen
}

/// Read the index once per claim. A size is only a hint. The compiler measures
/// the files it is about to copy and debits their actual cost before writing.
fn sizes(dir: &Path, source: &Path) -> io::Result<Sizes> {
    let index = dir.with_extension("sizes");
    if let Some(bytes) =
        regular::read(&index, INDEX_LIMIT).map_err(|_| io::Error::other("invalid seed index"))?
    {
        return Ok(serde_json::from_slice(&bytes)?);
    }
    let mut sizes = Sizes::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let label = entry.file_name();
        let Some((name, _)) = label.to_str().and_then(|label| label.split_once('-')) else {
            continue;
        };
        let cost = sizes.entry(dir.join(name)).or_default();
        *cost = cost.saturating_add(size::allocated(&entry.path())?);
    }
    let data = serde_json::to_vec(&sizes)?;
    atomic::write_unflushed(&index, &data).map_err(|e| io::Error::other(e.cause))?;
    Ok(sizes)
}

#[cfg(test)]
#[test]
fn a_small_crate_cannot_get_a_large_crates_place_by_starting_first() {
    let sizes = [("a", 3), ("b", 6), ("c", 2), ("d", 9)];
    let costs = sizes.map(|(name, bytes)| (PathBuf::from(name), bytes));
    let chosen = largest(costs.into(), &mut 8);
    assert_eq!(chosen, [PathBuf::from("b"), PathBuf::from("c")].into());
}
