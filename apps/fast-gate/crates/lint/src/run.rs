//! Runs one unit: reads the tool's version and refuses a mismatch, answers each unchanged file from
//! the cache for a tool whose rules read one file at a time, gives the tool the rest, and reads its
//! report into findings.

use crate::cache::{Cache, UnitKey};
use crate::finding::{Finding, Place};
use crate::parse::{self, Output};
use crate::process::{self, Failed};
use crate::result::UnitResult;
use crate::tool::{Mode, Scope};
use crate::unit::Unit;
use crate::{files, tool};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// What every unit of one run shares.
#[derive(Debug, Clone, Copy)]
pub struct Ctx<'a> {
    /// The project root, absolute.
    pub root: &'a Path,
    /// Every file git tracks or would add under the root, relative to it.
    pub project_files: &'a [String],
    /// `None` runs every file, as with `--no-cache`.
    pub cache: Option<&'a Cache>,
    pub mode: Mode,
    /// The threads each tool with a thread flag may use.
    pub threads: usize,
    /// How long one tool process may run.
    pub limit: Duration,
}

/// The longest file list given to one tool process, in bytes, well under the system's limit.
const ARGV_BYTES: usize = 96 * 1024;

pub fn run(unit: &Unit, ctx: Ctx<'_>) -> UnitResult {
    let start = Instant::now();
    let mut result = UnitResult::new(&unit.name, unit.tool.name());
    let Some(base) = unit.tool.arguments(ctx.mode, ctx.threads) else {
        return result;
    };
    let version = match version(unit, ctx) {
        Ok(v) => v,
        Err(d) => return result.not_run(*d),
    };
    result.version = Some(version.clone());
    let mut arguments = base;
    arguments.extend(unit.args.iter().cloned());
    result = match unit.tool.scope() {
        Scope::File => by_file(unit, ctx, &version, &arguments, result),
        Scope::Unit => whole(unit, ctx, &arguments, result),
    };
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.judged()
}

/// The tool's version, which must be the one the unit pins.
fn version(unit: &Unit, ctx: Ctx<'_>) -> fast_gate_diag::Result<String> {
    let mut argv = unit.launcher.clone();
    argv.push("--version".to_owned());
    let out = process::run(&argv, &unit.cwd(ctx.root), ctx.limit).map_err(|f| failed(unit, f))?;
    let found = (out.code == Some(0))
        .then(|| tool::version_in(&format!("{}\n{}", out.stdout, out.stderr)))
        .flatten();
    match found {
        Some(v) if v == unit.version => Ok(v),
        Some(v) => Err(Box::new(Diagnostic::error(
            &code::TOOL_VERSION,
            format!(
                "{}: `{}` is {} {v}, and the unit pins {}",
                unit.name,
                unit.launcher.join(" "),
                unit.tool.name(),
                unit.version
            ),
        ))),
        None => Err(Box::new(Diagnostic::error(
            &code::TOOL_VERSION,
            format!(
                "{}: `{} --version` gave no version (exit {:?}): {}",
                unit.name,
                unit.launcher.join(" "),
                out.code,
                parse::excerpt(&format!("{}{}", out.stdout, out.stderr))
            ),
        ))),
    }
}

/// A unit whose tool checks the whole unit every time.
fn whole(unit: &Unit, ctx: Ctx<'_>, arguments: &[String], mut result: UnitResult) -> UnitResult {
    let paths = if unit.tool.takes_files() {
        unit.paths.clone()
    } else {
        Vec::new()
    };
    match tool_run(unit, ctx, arguments, &paths) {
        Ok(found) => result.findings = found,
        Err(d) => return result.not_run(*d),
    }
    result
}

/// A unit whose tool reads one file at a time: cached files are answered, the rest are run.
fn by_file(
    unit: &Unit,
    ctx: Ctx<'_>,
    version: &str,
    arguments: &[String],
    mut result: UnitResult,
) -> UnitResult {
    let all = match files::checked(unit, ctx.project_files) {
        Ok(all) => all,
        Err(e) => return result.not_run(bad_unit(unit, &e)),
    };
    if all.is_empty() {
        let why = format!(
            "{}: no file of a kind {} reads under {:?}",
            unit.name,
            unit.tool.name(),
            unit.paths
        );
        return result.not_run(Diagnostic::error(&code::NO_FILES, why));
    }
    result.files = all.len();
    let key = ctx
        .cache
        .filter(|_| ctx.mode == Mode::Check)
        .and_then(|_| unit_key(unit, ctx, version, arguments));
    let (stale, keys) = answered(&all, ctx, key.as_ref(), &mut result);
    result.checked = stale.len();
    for chunk in chunks(&stale) {
        let paths: Vec<String> = chunk
            .iter()
            .filter_map(|f| unit.from_root(f))
            .map(str::to_owned)
            .collect();
        match tool_run(unit, ctx, arguments, &paths) {
            Ok(found) => {
                keep(ctx.cache, chunk, &keys, &found, &mut result.problems);
                result.findings.extend(found);
            }
            Err(d) => return result.not_run(*d),
        }
    }
    result
}

/// Splits the files into the stale ones and the cached ones, whose findings join `result`. Returns
/// the stale files and their keys.
fn answered(
    all: &[String],
    ctx: Ctx<'_>,
    key: Option<&UnitKey>,
    result: &mut UnitResult,
) -> (Vec<String>, BTreeMap<String, String>) {
    let mut stale = Vec::new();
    let mut keys = BTreeMap::new();
    for file in all {
        let file_key = key.and_then(|k| {
            let content = std::fs::read(ctx.root.join(file)).ok()?;
            Some(k.file(file, &content))
        });
        let hit = file_key.as_ref().zip(ctx.cache).and_then(|(k, c)| c.get(k));
        match (hit, file_key) {
            (Some(found), _) => {
                result.cached += 1;
                result.findings.extend(found);
            }
            (None, k) => {
                if let Some(k) = k {
                    keys.insert(file.clone(), k);
                }
                stale.push(file.clone());
            }
        }
    }
    (stale, keys)
}

/// The key every file of the unit shares, or `None` when the unit cannot be cached: a config file
/// could not be read, or one pulls in a file fast-gate cannot follow.
fn unit_key(unit: &Unit, ctx: Ctx<'_>, version: &str, arguments: &[String]) -> Option<UnitKey> {
    let mut config = Vec::new();
    for path in files::config_inputs(unit, ctx.project_files) {
        let content = std::fs::read(ctx.root.join(&path)).ok();
        let text = content.as_deref().map(String::from_utf8_lossy);
        let name = path.rsplit('/').next().unwrap_or(&path);
        let ignore_file = name.ends_with("ignore");
        if !ignore_file
            && text.is_some_and(|t| unit.tool.config_reach_words().iter().any(|w| t.contains(w)))
        {
            return None;
        }
        config.push((path, content));
    }
    let mut parts = unit.launcher.clone();
    parts.extend(arguments.iter().cloned());
    parts.push(format!("root={}", unit.root));
    UnitKey::new(unit.tool.name(), version, &parts, &config)
}

/// Keeps each file's findings when every finding names a file of the chunk. A finding about no file
/// of the chunk, such as a run-wide error, means the chunk's results are not one file's each.
fn keep(
    cache: Option<&Cache>,
    chunk: &[String],
    keys: &BTreeMap<String, String>,
    found: &[Finding],
    problems: &mut Vec<Diagnostic>,
) {
    let mut by_file: BTreeMap<&str, Vec<Finding>> =
        chunk.iter().map(|f| (f.as_str(), Vec::new())).collect();
    let mut all_placed = true;
    for f in found {
        match f.file.as_deref().and_then(|p| by_file.get_mut(p)) {
            Some(list) => list.push(f.clone()),
            None => all_placed = false,
        }
    }
    if let (Some(cache), true) = (cache, all_placed) {
        for (file, list) in &by_file {
            if let Some(Err(d)) = keys.get(*file).map(|k| cache.put(k, list)) {
                problems.push(*d);
                break;
            }
        }
    }
}

/// The files in runs short enough for one command line.
fn chunks(files: &[String]) -> Vec<&[String]> {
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

/// Runs the tool over `paths`, from the unit's root, and reads its report.
fn tool_run(
    unit: &Unit,
    ctx: Ctx<'_>,
    arguments: &[String],
    paths: &[String],
) -> fast_gate_diag::Result<Vec<Finding>> {
    let mut argv = unit.launcher.clone();
    argv.extend(arguments.iter().cloned());
    argv.extend(paths.iter().cloned());
    let cwd = unit.cwd(ctx.root);
    let out: Output = process::run(&argv, &cwd, ctx.limit).map_err(|f| failed(unit, f))?;
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    parse::read(unit.tool, ctx.mode, &out, place).map_err(|why| {
        let printed = parse::excerpt(&format!("{}\n{}", out.stdout, out.stderr));
        Diagnostic::error(
            &code::TOOL_OUTPUT,
            format!("{}: {} {why}", unit.name, unit.tool.name()),
        )
        .note(format!("it printed: {printed}"))
        .into()
    })
}

fn failed(unit: &Unit, f: Failed) -> Box<Diagnostic> {
    Box::new(match f {
        Failed::Start(why) => {
            Diagnostic::error(&code::TOOL_MISSING, format!("{}: {why}", unit.name))
        }
        Failed::Timeout(limit) => Diagnostic::error(
            &code::TOOL_TIMEOUT,
            format!(
                "{}: {} ran past {}s and was stopped",
                unit.name,
                unit.tool.name(),
                limit.as_secs()
            ),
        ),
    })
}

fn bad_unit(unit: &Unit, why: &str) -> Diagnostic {
    Diagnostic::error(&code::BAD_UNIT, format!("{}: {why}", unit.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_are_split_and_short_ones_kept_whole() {
        let short: Vec<String> = (0..10).map(|i| format!("f{i}.py")).collect();
        assert_eq!(chunks(&short).len(), 1);
        let long: Vec<String> = (0..20_000)
            .map(|i| format!("apps/x/file{i:05}.py"))
            .collect();
        let parts = chunks(&long);
        assert!(parts.len() > 1);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), long.len());
        assert!(chunks(&[]).is_empty());
    }
}
