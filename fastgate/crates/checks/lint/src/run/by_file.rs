//! Run the formatter in chunks small enough for one command line.

use super::{Ctx, Scope, invoke};
use crate::inputs::Paths;
use crate::tool::Argv;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::finding::Finding;
use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit, Reported, UnitResult};
use fastgate_workspace::check::{Language, Tool, Unit};
use std::collections::BTreeSet;

/// The most bytes of paths in one call. Windows holds a whole command line in 32 KiB.
const ARGV_BYTES: usize = if cfg!(windows) { 24 << 10 } else { 96 << 10 };

pub fn run(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &Paths,
    scope: Scope<'_>,
    result: &UnitResult,
) -> invoke::Result<Option<Evidence>> {
    let files: Vec<_> = paths
        .tree
        .iter()
        .filter(|f| scope.allows(f))
        .cloned()
        .collect();
    if files.is_empty() && scope.partial() {
        return Ok(None);
    }
    // The files the tool skipped last time are asked about apart, so a kind or a rule it skips
    // costs one call while it still skips them, and halving only finds what changed.
    let hint = super::skip_hint::Hint::of(unit, ctx);
    let hinted = hint.read();
    let (before, rest): (Vec<_>, Vec<_>) = files.iter().cloned().partition(|f| hinted.contains(f));
    let mut observed = Observation::default();
    for chunk in chunks(&rest).into_iter().chain(chunks(&before)) {
        observed.append(observe(unit, ctx, argv, chunk)?);
    }
    if observed.outside {
        return Ok(Some(Evidence::outside_batch(
            result.clone(),
            observed.findings,
        )));
    }
    observed.files.sort();
    observed.findings.sort();
    if scope.partial()
        && observed.files.is_empty()
        && !files.iter().any(|path| Language::of_path(path).is_some())
    {
        return Ok(None);
    }
    if !scope.partial() {
        paths
            .ensure_covered(unit, &observed.files)
            .map_err(|why| invoke::error(&code::NO_FILES, format!("{}: {why}", unit.name)))?;
        if custom_walk(unit) {
            let native = invoke::check(unit, ctx, argv, &paths.formatter_paths())?;
            if native.outside(unit, ctx, &files, &[])? {
                return Ok(Some(Evidence::outside_batch(
                    result.clone(),
                    native.report.findings,
                )));
            }
            consistent(unit, native.report, &observed)?;
        }
    }
    let evidence = record(unit, result, &files, observed)?;
    hint.keep(&hinted, &paths.tree, &files, evidence.left_out());
    Ok(Some(evidence))
}

fn record(
    unit: &Unit,
    result: &UnitResult,
    files: &[String],
    observed: Observation,
) -> invoke::Result<Evidence> {
    let mut evidence = Evidence::files(result.clone(), files);
    evidence
        .record_invocation(Invocation {
            unit: (&unit.name, unit.tool.name()),
            exit: observed.exit,
            supplied: files,
            reported: Reported::Files(&observed.files),
            dependencies: &[],
            findings: observed.findings,
        })
        .map_err(|why| invoke::bad_batch(unit, why))?;
    Ok(evidence)
}

/// These options can include files which Git's standard ignore rules keep out of its inventory.
fn custom_walk(unit: &Unit) -> bool {
    unit.args.iter().any(|arg| {
        matches!(
            arg.split('=').next(),
            Some("--ignore-path" | "--with-node-modules")
        )
    })
}

struct Observation {
    outside: bool,
    files: Vec<String>,
    findings: Vec<Finding>,
    exit: InvocationExit,
}

impl Default for Observation {
    fn default() -> Self {
        Self {
            outside: false,
            files: Vec::new(),
            findings: Vec::new(),
            exit: InvocationExit::Clean,
        }
    }
}

impl Observation {
    fn append(&mut self, mut other: Self) {
        self.outside |= other.outside;
        self.files.append(&mut other.files);
        self.findings.append(&mut other.findings);
        if other.exit == InvocationExit::Findings {
            self.exit = InvocationExit::Findings;
        }
    }
}

/// Identify the eligible files by subdividing only a partially checked batch. A batch of several
/// kinds is split by kind first, because a formatter skips whole kinds it cannot format, which lie
/// scattered through a sorted list, and halving costs two starts for each level above every
/// scattered file. The split only groups the questions: the tool's own count still decides
/// every file, and a kind it takes in part is halved as before.
fn observe(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    chunk: &[String],
) -> invoke::Result<Observation> {
    let checked = invoke::check(unit, ctx, argv, &words(unit, chunk))?;
    if checked.outside(unit, ctx, chunk, &[])? {
        return Ok(Observation {
            outside: true,
            findings: checked.report.findings,
            ..Observation::default()
        });
    }
    let report = checked.report;
    let count = report.checked.unwrap_or_else(|| {
        report
            .findings
            .iter()
            .filter_map(|f| f.file.as_deref())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    });
    if count > chunk.len() {
        return Err(invoke::unreadable(
            unit,
            "the formatter checked more files than supplied",
        ));
    }
    if count == 0 || count == chunk.len() {
        let files = if count == 0 {
            Vec::new()
        } else {
            chunk.to_vec()
        };
        return Ok(Observation {
            outside: false,
            files,
            findings: report.findings,
            exit: if count == 0 {
                InvocationExit::Clean
            } else {
                checked.exit
            },
        });
    }
    let kinds = by_kind(chunk);
    let mut split = Observation::default();
    if kinds.len() > 1 {
        for group in kinds.values() {
            split.append(observe(unit, ctx, argv, group)?);
        }
        split.files.sort();
        split.findings.sort();
    } else {
        let (left, right) = chunk.split_at(chunk.len() / 2);
        split.append(observe(unit, ctx, argv, left)?);
        split.append(observe(unit, ctx, argv, right)?);
    }
    if !split.outside {
        consistent(unit, report, &split)?;
    }
    Ok(split)
}

/// The files of `chunk` by their kind: the extension of the file's name, or the whole name when it
/// has none, in the chunk's order within each kind.
fn by_kind(chunk: &[String]) -> std::collections::BTreeMap<&str, Vec<String>> {
    let mut kinds = std::collections::BTreeMap::<_, Vec<_>>::new();
    for path in chunk {
        kinds.entry(kind(path)).or_default().push(path.clone());
    }
    kinds
}

fn kind(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension,
        _ => name,
    }
}

/// A formatter given every file also sees pictures and other kinds it cannot read.
pub fn omissions(tool: Tool, unit: &UnitResult) -> impl Iterator<Item = &String> {
    let kinds = (tool == Tool::Oxfmt && !unit.left_out().is_empty()).then(|| {
        unit.covered_paths()
            .iter()
            .map(|path| kind(path))
            .collect::<BTreeSet<_>>()
    });
    unit.left_out().iter().filter(move |path| {
        kinds
            .as_ref()
            .is_none_or(|kinds| Language::of_path(path).is_some() || kinds.contains(kind(path)))
    })
}

fn consistent(
    unit: &Unit,
    report: crate::parse::Report,
    split: &Observation,
) -> invoke::Result<()> {
    let mut original = report.findings;
    original.sort();
    let mut replayed = split.findings.clone();
    replayed.sort();
    if report
        .checked
        .is_some_and(|count| count != split.files.len())
        || original != replayed
    {
        return Err(invoke::unreadable(
            unit,
            "formatter reports disagree when checking the same files",
        ));
    }
    Ok(())
}

/// The files as the tool's own operands.
pub(super) fn words(unit: &Unit, chunk: &[String]) -> Vec<String> {
    chunk
        .iter()
        .filter_map(|f| unit.from_root(f))
        .map(fastgate_workspace::check::paths::word)
        .collect()
}

/// The fewest files worth a call of their own beside another one, so a call's start stays small
/// beside its work.
const BATCH_FILES: usize = 50;

/// The files split into even batches for calls of a tool that uses one thread, at most one for each
/// of `lanes` unless a command line cannot hold that many.
pub fn batches(files: &[String], lanes: usize) -> Vec<&[String]> {
    let calls = (files.len() / BATCH_FILES).clamp(1, lanes.max(1));
    let size = files.len().div_ceil(calls).max(1);
    files.chunks(size).flat_map(chunks).collect()
}

/// The files split into batches that fit one command line.
pub fn chunks(files: &[String]) -> Vec<&[String]> {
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
    fn a_kind_is_the_names_extension_or_the_whole_name() {
        let files: Vec<String> = [
            "a/b.ts",
            "a/c.d.ts",
            "e.ts",
            "a/.gitignore",
            "a/LICENSE",
            "f.png",
        ]
        .map(String::from)
        .into();
        let kinds = by_kind(&files);
        let kinds: Vec<_> = kinds.iter().map(|(k, v)| (*k, v.len())).collect();
        assert_eq!(
            kinds,
            [(".gitignore", 1), ("LICENSE", 1), ("png", 1), ("ts", 3)]
        );
    }

    #[test]
    fn long_lists_are_split_and_short_ones_kept_whole() {
        let short: Vec<String> = (0..10).map(|i| format!("f{i}.ts")).collect();
        assert_eq!(chunks(&short).len(), 1);
        let long: Vec<String> = (0..20_000)
            .map(|i| format!("apps/x/file{i:05}.ts"))
            .collect();
        let parts = chunks(&long);
        assert!(parts.len() > 1);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), long.len());
        assert!(chunks(&[]).is_empty());
    }

    #[test]
    fn batches_share_the_files_out_over_the_lanes_in_order() {
        let files = |count| -> Vec<String> { (0..count).map(|i| format!("f{i}.rs")).collect() };
        for (count, lanes, sizes) in [
            (0, 8, &[][..]),
            (99, 8, &[99]),
            (100, 8, &[50, 50]),
            (1_000, 1, &[1_000]),
            (1_000, 0, &[1_000]),
            (1_001, 3, &[334, 334, 333]),
        ] {
            let files = files(count);
            let parts = batches(&files, lanes);
            let found: Vec<_> = parts.iter().map(|part| part.len()).collect();
            assert_eq!(found, sizes, "{count} files on {lanes} lanes");
            assert_eq!(parts.concat(), files);
        }
        let long: Vec<String> = (0..3).map(|i| format!("{i}").repeat(ARGV_BYTES)).collect();
        assert_eq!(
            batches(&long, 1).len(),
            3,
            "each call fits one command line"
        );
    }
}
