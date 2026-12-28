//! A crate's library and tests share a rustc name. Reserve them together, starting
//! with the largest names that fit, regardless of which compiler starts first.

use super::{Seeds, lane, namespace_key};
use fastgate_base::fs::{atomic, regular, size};
use fastgate_queue::builds::Cache;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

type Sizes = BTreeMap<PathBuf, u64>;
const INDEX_LIMIT: usize = 1024 * 1024;
const OWN: &str = "own";

pub(super) fn reserve(seeds: Seeds, cache: &mut Cache) -> io::Result<Option<BTreeSet<PathBuf>>> {
    let mut costs = Sizes::new();
    for (workspace, source) in seeds.sources {
        let dir = cache.directory().join(namespace_key(&workspace, &source));
        if let Some(own) = &seeds.own {
            let record = serde_json::to_vec(own)?;
            atomic::write_unflushed(&dir.with_extension(OWN), &record)
                .map_err(|e| io::Error::other(e.cause))?;
        }
        let units = seeds.own.as_ref().map(|own| &own.units);
        costs.extend(sizes(&dir, &source, units)?);
    }
    let total = costs.values().copied().fold(0u64, u64::saturating_add);
    let original = cache.directory().to_owned();
    cache.reserve_for_load(total)?;
    if cache.directory() != original {
        costs = costs
            .into_iter()
            .map(|(dir, bytes)| {
                let relative = dir.strip_prefix(&original).map_err(io::Error::other)?;
                Ok((cache.directory().join(relative), bytes))
            })
            .collect::<io::Result<_>>()?;
    }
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

/// The lane's folders that are this checkout's, as [`reserve`] left them for the compilers that
/// use `dir`, or `None` when `dir` is for no lane.
pub(super) fn own(dir: &Path) -> Option<lane::seeds::Seeds> {
    let bytes = regular::read(&dir.with_extension(OWN), INDEX_LIMIT).ok()??;
    serde_json::from_slice(&bytes).ok()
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
/// its last disk session and reserves room before writing the next one.
fn sizes(dir: &Path, source: &Path, units: Option<&BTreeSet<PathBuf>>) -> io::Result<Sizes> {
    let index = dir.with_extension("sizes");
    if let Some(bytes) =
        regular::read(&index, INDEX_LIMIT).map_err(|_| io::Error::other("invalid seed index"))?
    {
        return Ok(serde_json::from_slice(&bytes)?);
    }
    let mut sizes = Sizes::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if units.is_some_and(|mine| !mine.contains(Path::new(&entry.file_name())))
            || !entry.file_type()?.is_dir()
        {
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
