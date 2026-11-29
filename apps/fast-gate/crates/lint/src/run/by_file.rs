//! A unit whose tool judges each file alone: a formatter, whose verdict on a file depends on that
//! file and its configs only. It is given every file git lists under the unit's paths and skips the
//! kinds it does not format, so its own support decides what is checked. Each file's answer is kept
//! on its own, and only the files with no kept answer are given to the tool.
//!
//! Nothing is kept until the run is over and no input changed, so an edited file never leaves an
//! answer about content that is gone. A run the tool could not count, such as one that stopped on a
//! file it cannot parse, keeps nothing either.

use super::{Ctx, invoke, key};
use crate::finding::Finding;
use crate::inputs::{Paths, configs, snapshot::Snapshot};
use crate::result::UnitResult;
use crate::tool::Argv;
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::{Cache, Digest, KeyBuilder};
use std::collections::BTreeMap;

/// The longest file list given to one tool process, in bytes, well under the system's limit.
const ARGV_BYTES: usize = 96 * 1024;

/// What the stale files' runs left.
#[derive(Default)]
struct Ran {
    /// Whether any run checked a file: it counted one, or reported a finding, or was not a check.
    answered: bool,
    keep: Vec<(Digest, Vec<Finding>)>,
}

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    version: &str,
    argv: &Argv,
    paths: &Paths,
    mut result: UnitResult,
) -> UnitResult {
    match checked(unit, ctx, (version, argv), paths, &mut result) {
        Ok(()) => result.complete(),
        Err(d) => result.not_run(*d),
    }
}

/// Each file's findings into `result`: kept ones from the cache, the rest from the tool.
fn checked(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (version, argv): (&str, &Argv),
    paths: &Paths,
    result: &mut UnitResult,
) -> invoke::Result<()> {
    result.files = paths.tree.len();
    let resolved = configs::resolve(unit, ctx.root, &paths.tree);
    let watched: Vec<String> = paths.tree.iter().chain(&resolved.paths).cloned().collect();
    let before = super::snapshot(unit, ctx, &watched)?;
    let uncached = resolved.uncached.as_deref();
    let cache = super::cache_for(unit, ctx, uncached, &mut result.problems);
    let base = config_key(unit, ctx, (version, argv), &resolved, &before);
    let keys: BTreeMap<&str, Digest> = paths
        .tree
        .iter()
        .filter_map(|f| Some((f.as_str(), key::file(&base, f, before.get(f)?))))
        .collect();
    let stale = answered(&paths.tree, &keys, cache, result);
    let ran = checks(unit, ctx, argv, &stale, &keys, &mut result.findings)?;
    if result.cached == 0 && !ran.answered {
        let (tool, n) = (unit.tool.name(), paths.tree.len());
        let why = format!(
            "{}: {tool} checked none of the {n} file(s) it was given: ignore rules or its supported kinds left none",
            unit.name
        );
        return Err(Box::new(Diagnostic::error(&code::NO_FILES, why)));
    }
    super::unchanged(unit, ctx, &before, &watched)?;
    result.checked = stale.len();
    if let Some(d) = cache.and_then(|c| ran.keep.iter().find_map(|(k, f)| c.put(k, f).err())) {
        result.problems.push(*d);
    }
    Ok(())
}

/// The key every file's key starts from: the tool, its version and arguments, and the configs it
/// reads, not the other files, because a formatter's verdict on a file reads that file alone.
fn config_key(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (version, argv): (&str, &Argv),
    resolved: &configs::Resolved,
    before: &Snapshot,
) -> KeyBuilder {
    let configs: Vec<_> = before
        .present()
        .filter(|(p, _)| resolved.paths.contains(*p))
        .collect();
    key::base(unit, ctx, version, argv, &configs)
}

/// The files with no kept answer; each kept answer joins `result`.
fn answered<'a>(
    files: &'a [String],
    keys: &BTreeMap<&str, Digest>,
    cache: Option<&Cache>,
    result: &mut UnitResult,
) -> Vec<&'a String> {
    let mut stale = Vec::new();
    for f in files {
        match cache.zip(keys.get(f.as_str())).and_then(|(c, k)| c.get(k)) {
            Some(found) => {
                result.cached += 1;
                result.findings.extend(found);
            }
            None => stale.push(f),
        }
    }
    stale
}

/// Runs the tool over the stale files in command lines short enough for the system.
fn checks(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    stale: &[&String],
    keys: &BTreeMap<&str, Digest>,
    found: &mut Vec<Finding>,
) -> invoke::Result<Ran> {
    let mut ran = Ran::default();
    for chunk in chunks(stale) {
        let given: Vec<String> = chunk
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(crate::inputs::word)
            .collect();
        let report = invoke::check(unit, ctx, argv, &given)?;
        let counted = report.checked.unwrap_or(0);
        ran.answered |=
            counted > 0 || !report.findings.is_empty() || ctx.mode != crate::tool::Mode::Check;
        if counted > 0 {
            ran.keep.extend(per_file(chunk, keys, &report.findings));
        }
        found.extend(report.findings);
    }
    Ok(ran)
}

/// Each file's own findings, when every finding names a file of the chunk; none otherwise, because
/// a finding about no one file means the chunk's answers are not each file's.
fn per_file(
    chunk: &[&String],
    keys: &BTreeMap<&str, Digest>,
    found: &[Finding],
) -> Vec<(Digest, Vec<Finding>)> {
    let mut by_file: BTreeMap<&str, Vec<Finding>> =
        chunk.iter().map(|f| (f.as_str(), Vec::new())).collect();
    for f in found {
        match f.file.as_deref().and_then(|p| by_file.get_mut(p)) {
            Some(list) => list.push(f.clone()),
            None => return Vec::new(),
        }
    }
    by_file
        .into_iter()
        .filter_map(|(f, list)| Some((keys.get(f)?.clone(), list)))
        .collect()
}

/// The files in runs short enough for one command line.
fn chunks<'a>(files: &'a [&'a String]) -> Vec<&'a [&'a String]> {
    let mut out = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, f) in files.iter().enumerate() {
        if bytes + f.len() + 1 > ARGV_BYTES && i > start {
            out.push(&files[start..i]);
            (start, bytes) = (i, 0);
        }
        bytes += f.len() + 1;
    }
    if start < files.len() {
        out.push(&files[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_are_split_and_short_ones_kept_whole() {
        let short: Vec<String> = (0..10).map(|i| format!("f{i}.ts")).collect();
        let short: Vec<&String> = short.iter().collect();
        assert_eq!(chunks(&short).len(), 1);
        let long: Vec<String> = (0..20_000)
            .map(|i| format!("apps/x/file{i:05}.ts"))
            .collect();
        let long: Vec<&String> = long.iter().collect();
        let parts = chunks(&long);
        assert!(parts.len() > 1);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), long.len());
        assert!(chunks(&[]).is_empty());
    }
}
