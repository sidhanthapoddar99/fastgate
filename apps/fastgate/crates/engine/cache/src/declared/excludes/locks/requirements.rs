//! Follow the local files pip includes from the selected requirements entry point.

use super::{canonical_file, probe};
use fastgate_base::fs::regular;
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    time::Instant,
};

const MAX_FILES: usize = 128;
const MAX_FILE_BYTES: usize = 1 << 20;

pub(super) fn closure(
    root: &Path,
    entry: PathBuf,
    until: Instant,
) -> io::Result<BTreeSet<PathBuf>> {
    let mut inputs = BTreeSet::new();
    let mut pending = vec![entry];
    while let Some(path) = pending.pop() {
        probe::remaining(until)?;
        if !inputs.insert(path.clone()) {
            continue;
        }
        if inputs.len() > MAX_FILES {
            return Err(io::Error::other("too many requirements files"));
        }
        let real = canonical_file(root, &path)?;
        let bytes = regular::read(&real, MAX_FILE_BYTES)
            .map_err(|_| {
                io::Error::other("a requirements file could not be read within its limit")
            })?
            .ok_or_else(|| io::Error::other("a requirements file disappeared"))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| io::Error::other("a requirements file is not UTF-8"))?;
        let parent = path.parent().unwrap_or(Path::new(""));
        let text = text.replace("\\\r\n", "").replace("\\\n", "");
        for line in text.lines() {
            probe::remaining(until)?;
            if let Some(include) = included_file(line)? {
                pending.push(parent.join(include));
                if pending.len() > MAX_FILES {
                    return Err(io::Error::other("too many requirements includes"));
                }
            }
        }
    }
    Ok(inputs)
}

fn included_file(line: &str) -> io::Result<Option<&str>> {
    let line = line.trim_start_matches('\u{feff}').trim_start();
    let Some(value) = include_operand(line) else {
        return Ok(None);
    };
    let bad = || io::Error::other("a requirements include has no verifiable local path");
    let value = value.trim();
    let path = if let Some(quote) = value.chars().next().filter(|c| matches!(c, '\'' | '"')) {
        let (path, rest) = value[1..].split_once(quote).ok_or_else(bad)?;
        if !rest.trim().is_empty() && !rest.trim_start().starts_with('#') {
            return Err(bad());
        }
        path
    } else {
        let mut words = value.splitn(2, char::is_whitespace);
        let path = words.next().unwrap_or("");
        if words
            .next()
            .is_some_and(|rest| !rest.trim().is_empty() && !rest.trim_start().starts_with('#'))
        {
            return Err(bad());
        }
        path
    };
    if path.is_empty()
        || path.starts_with('#')
        || (path.contains("${") || path.contains("://"))
        || path.contains('\\')
    {
        return Err(bad());
    }
    Ok(Some(path))
}

fn include_operand(line: &str) -> Option<&str> {
    ["--requirement", "--constraint"]
        .into_iter()
        .find_map(|option| {
            let rest = line.strip_prefix(option)?;
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                Some(rest)
            } else {
                rest.strip_prefix('=')
            }
        })
        .or_else(|| line.strip_prefix("-r").or_else(|| line.strip_prefix("-c")))
}
