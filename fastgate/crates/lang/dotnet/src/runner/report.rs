//! What one start of `dotnet test` left, and what it adds up to. A pass needs a whole report of
//! every module, a clean exit and no error of the build.

use super::start::Heard;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::case::junit::number_duplicates;
use fastgate_run::case::trx::{self, Test};
use fastgate_run::command::whole_end;
use fastgate_run::contract::{Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::{CaseId, CaseResult, Reported};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the report files of one run hold.
#[derive(Debug, Default)]
struct Found {
    files: usize,
    rows: Vec<CaseResult>,
    errors: Vec<String>,
}

pub(super) fn executed(
    ctx: &RunCtx<'_>,
    folder: &Path,
    heard: Heard,
    filter: Option<&Filter>,
    sink: &mut dyn ResultSink,
) -> Executed {
    let broken = !heard.ended.killed && heard.ended.exit != Some(0);
    let found = read(folder);
    let nothing = found.as_ref().is_ok_and(|found| found.rows.is_empty());
    if broken
        && nothing
        && let Some(unbuilt) = unbuilt(ctx, &heard)
    {
        return unbuilt;
    }
    let outside = outside(ctx, &heard).filter(|_| broken);
    let mut exit = heard.ended.exit;
    let mut ids = Vec::new();
    let report = match found.and_then(|found| whole(found, &heard, outside.is_some())) {
        Err(why) => Report::Unreadable(why),
        Ok(mut rows) => {
            let all = rows.iter().any(failed);
            ids = judged(&rows, filter);
            rows.retain(|row| filter.is_none_or(|filter| filter.matches(&row.id)));
            rows.iter().for_each(|row| sink.case(row.clone()));
            // What nobody asked for, or the fault of the build, explains the exit.
            if broken && exit.is_some() && (all || outside.is_some()) && !rows.iter().any(failed) {
                exit = Some(0);
            }
            Report::Read(rows)
        }
    };
    let end = RunEnd {
        exit,
        killed: heard.ended.killed,
        crashed: heard.ended.exit.is_none() && !heard.ended.killed,
        no_cases: exit == Some(0) && matches!(&report, Report::Read(rows) if rows.is_empty()),
        report,
    };
    Executed::new(
        Listing::Cases(ids),
        Some(end),
        outside.into_iter().collect(),
    )
}

/// The rows, unless something says that they are not all there are.
fn whole(found: Found, heard: &Heard, explained: bool) -> Result<Vec<CaseResult>, String> {
    let Found {
        files,
        rows,
        errors,
    } = found;
    if heard.ended.killed {
        return Ok(rows);
    }
    if let Some(total) = heard.total.filter(|total| *total > rows.len()) {
        let held = rows.len();
        return Err(format!("{total} tests ran, and the reports hold {held}"));
    }
    if files == 0 {
        return Err("no test project wrote a report, so no test ran".to_owned());
    }
    if heard.files > files {
        let told = heard.files;
        return Err(format!(
            "{told} test modules wrote a report, and {files} are left"
        ));
    }
    match errors.first() {
        // It only repeats that a test failed, when one did.
        Some(error) if heard.ended.exit != Some(0) && !explained && !rows.iter().any(failed) => {
            Err(format!("a test module did not end well: {error}"))
        }
        _ => Ok(rows),
    }
}

fn failed(row: &CaseResult) -> bool {
    matches!(row.reported, Reported::Failed | Reported::TimedOut)
}

/// The cases that must give a result. One that skips itself is counted apart, unless the run asks
/// for nothing else, because then nothing proves what was asked.
fn judged(rows: &[CaseResult], filter: Option<&Filter>) -> Vec<CaseId> {
    let skipped = |row: &&CaseResult| row.reported == Reported::Skipped;
    let mut asked = rows
        .iter()
        .filter(|row| filter.is_some_and(|f| f.matches(&row.id)));
    let only_skipped = filter.is_some() && asked.all(|row| skipped(&row));
    let counts = rows.iter().filter(|row| only_skipped || !skipped(row));
    counts.map(|row| row.id.clone()).collect()
}

fn entries(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let held = std::fs::read_dir(folder).and_then(|held| {
        held.map(|entry| Ok(entry?.path()))
            .collect::<Result<_, _>>()
    });
    held.map_err(|e| format!("{}: {e}", folder.display()))
}

/// The report files in `folder` and in the folders of the modules below it.
fn read(folder: &Path) -> Result<Found, String> {
    let mut files = entries(folder)?;
    let folders: Vec<_> = files.iter().filter(|file| file.is_dir()).cloned().collect();
    for module in folders {
        files.extend(entries(&module)?);
    }
    files.retain(|file| file.extension().is_some_and(|kind| kind == "trx"));
    files.sort();
    let mut found = Found {
        files: files.len(),
        ..Found::default()
    };
    let mut tests = Vec::new();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let wrong = |why: String| format!("the report {name}: {why}");
        let text = std::fs::read_to_string(&file).map_err(|e| wrong(e.to_string()))?;
        let run = trx::parse(&text).map_err(wrong)?;
        tests.extend(run.tests);
        found.errors.extend(run.errors);
    }
    found.rows = named(tests);
    Ok(found)
}

/// Each test by its project and then by its class: `<project>[<framework>] <class>.<test>`. The
/// framework is there only for a project whose tests ran on several. Tests that share a name are
/// numbered.
fn named(tests: Vec<Test>) -> Vec<CaseResult> {
    let mut frameworks = BTreeMap::<String, BTreeSet<Option<String>>>::new();
    for test in &tests {
        let (project, framework) = place(&test.module);
        frameworks.entry(project).or_default().insert(framework);
    }
    let mut rows = Vec::new();
    for Test {
        module,
        class,
        mut result,
    } in tests
    {
        let (mut name, framework) = place(&module);
        if let Some(framework) = framework.filter(|_| frameworks[&name].len() > 1) {
            name.push_str(&format!("[{framework}]"));
        }
        let own = &result.id.0;
        let full = own
            .strip_prefix(&class)
            .is_some_and(|rest| rest.starts_with('.'));
        let class = if full {
            String::new()
        } else {
            format!("{class}.")
        };
        result.id = CaseId(format!("{name} {class}{own}"));
        rows.push(result);
    }
    number_duplicates(&mut rows);
    rows
}

/// The project and the target framework of a module, from the path of its file, such as
/// `bin/Debug/net8.0/A.Tests.dll` or `artifacts/bin/A.Tests/debug_net8.0/A.Tests.dll`.
fn place(module: &str) -> (String, Option<String>) {
    let mut parts = module.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or_default();
    let name = [".dll", ".exe"]
        .iter()
        .find_map(|end| file.strip_suffix(end));
    let words = parts.flat_map(|part| part.split('_'));
    let framework = |word: &&str| {
        let rest = word.strip_prefix("netcoreapp").or(word.strip_prefix("net"));
        rest.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    let framework = words.map(str::trim).find(|word| framework(word));
    (
        name.unwrap_or(file).to_owned(),
        framework.map(str::to_owned),
    )
}

/// The whole target as one case, by its exit code, because of `why`.
pub(super) fn one_case(
    ctx: &RunCtx<'_>,
    heard: Heard,
    why: &str,
    sink: &mut dyn ResultSink,
) -> Executed {
    let mut end = whole_end(ctx.target, &heard.ended);
    let failed = !heard.ended.killed && heard.ended.exit != Some(0);
    if failed && let Some(unbuilt) = unbuilt(ctx, &heard) {
        return unbuilt;
    }
    if heard.ended.exit == Some(0) && heard.total == Some(0) {
        end.report = Report::Unreadable("no test ran".to_owned());
    }
    if let Report::Read(rows) = &mut end.report {
        for row in rows {
            if failed {
                row.output = Vec::from(heard.last.clone()).join("\n");
            }
            sink.case(row.clone());
        }
    }
    let whole = CaseId(ctx.target.to_owned());
    let mut executed = Executed::new(Listing::Cases(vec![whole]), Some(end), Vec::new());
    executed.warnings.push(Diagnostic::warning(
        &code::FOREIGN_KEY,
        format!(
            "target `{}`: its tests count as one case, because a TRX report names each test and \
             {why}. Add the package `Microsoft.Testing.Extensions.TrxReport` to each test project",
            ctx.target
        ),
    ));
    executed
}

/// A build that failed, so no test ran.
pub(super) fn unbuilt(ctx: &RunCtx<'_>, heard: &Heard) -> Option<Executed> {
    let fault = outside(ctx, heard)?;
    Some(Executed::new(Listing::Unbuilt(fault), None, Vec::new()))
}

/// The errors of the build, the first one with its place.
fn outside(ctx: &RunCtx<'_>, heard: &Heard) -> Option<Diagnostic> {
    let (first, more) = heard.errors.split_first()?;
    let fault = Diagnostic::error(
        &code::TARGET_FAILED,
        format!("target `{}`: the build failed", ctx.target),
    );
    let fault = ToolError::explain(Some(first.clone()), fault);
    Some(
        more.iter()
            .fold(fault, |fault, more| fault.note(&more.text)),
    )
}

#[cfg(test)]
mod tests;
