//! `fastgate check --reads <target>`: run the target once under a watch of the whole checkout,
//! and name each file it opened that its pass does not count, with the config line that would.
//! It answers from no pass, stores none and keeps nothing a later run reads. Exit 0 once the
//! report ran, whatever it found; 2 for an unknown target or a config error; 3 when nothing could
//! be watched, because an empty list would read as a target that reads nothing.

mod lines;

use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::selection;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::config as code};
use fastgate_reuse::observe::Folders;
use fastgate_run::verdict_cache::Audit;
use fastgate_workspace::config::Loaded;
use lines::{Found, Line};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What the JSON document's `reads` holds.
#[derive(Serialize)]
struct Report<'a> {
    target: &'a str,
    /// The run's own exit code and its target's status, as `fastgate run --json` gives them.
    run: Ran,
    /// Whether every folder was watched and the reads could be checked against a key.
    complete: bool,
    folders: Folders,
    roots: BTreeMap<String, Folders>,
    discovery_truncated: bool,
    lost_events: bool,
    gaps: Vec<String>,
    protected: usize,
    files: Vec<Found>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unclassified: Vec<String>,
    lines: Vec<Line>,
    /// The steps before the target that do not say what they read.
    #[serde(skip)]
    unsaid: Vec<String>,
}

#[derive(Serialize)]
struct Ran {
    exit_code: Option<u64>,
    status: Option<String>,
}

pub(super) fn run(ctx: &Ctx, m: &ArgMatches, target: &str) -> Result<Outcome, Failure> {
    let (options, mut diagnostics) = super::load_options(m)?;
    let loaded = match fastgate_workspace::config::load(&options) {
        Ok(loaded) => loaded,
        Err(d) => {
            diagnostics.extend(selection::missing::name_projects(&options, d));
            return Err(Failure(diagnostics));
        }
    };
    let picked = crate::runview::named(&loaded, &[target.to_owned()])?;
    watchable(fastgate_reuse::observe::AVAILABLE)?;
    let (outcome, audits) = crate::commands::run::audit::run(ctx, m, &loaded, &picked)?;
    let ran = ran(outcome, &loaded, &mut diagnostics);
    report(&loaded, target, ran, audits, diagnostics)
}

/// Refuses on a system that cannot watch file opens, where a report would list nothing.
fn watchable(available: bool) -> Result<(), Failure> {
    match available {
        true => Ok(()),
        false => Err(Diagnostic::error(
            &code::READS_UNWATCHED,
            "this system cannot watch which files a program opens; only Linux can, so run \
             `fastgate check --reads` there",
        )
        .into()),
    }
}

/// Keep the run's exit and verdict. Cleanup failures warn the reader of a completed audit.
fn ran(mut outcome: Outcome, loaded: &Loaded, diagnostics: &mut Vec<Diagnostic>) -> Value {
    let Some(printed) = outcome.supervised_output() else {
        return Value::Null;
    };
    let run = serde_json::from_str(&printed.stdout).unwrap_or(Value::Null);
    let mut cleanup = outcome.all_diagnostics(true);
    if !cleanup.is_empty() {
        let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
        for d in &mut cleanup {
            d.severity = fastgate_diag::Severity::Warning;
            fastgate_run::judge::mask::mask_diagnostic(d, &|s| redactor.apply(s));
        }
        diagnostics.extend(cleanup);
    }
    run
}

fn report(
    loaded: &Loaded,
    target: &str,
    run: Value,
    audits: Vec<Audit>,
    mut diagnostics: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    if audits.iter().all(|audit| audit.unwatched.is_some()) {
        return Err(unwatched(target, &run, &audits, diagnostics));
    }
    let mut files = Vec::new();
    let mut unclassified = Vec::new();
    let mut gaps = missing_parts(loaded, target, &audits);
    let mut roots = BTreeMap::<String, Folders>::new();
    let mut folders = Folders::default();
    for audit in &audits {
        if let Some(why) = &audit.unwatched {
            gaps.push(format!("could not audit `{}` because {why}", audit.target));
        } else {
            unclassified.extend(audit.unclassified.iter().cloned());
            files.extend(lines::found(&loaded.project, &audit.target, &audit.files));
        }
        gaps.extend(audit.gaps.iter().cloned());
        for (root, counts) in &audit.roots {
            *roots.entry(root.clone()).or_default() += *counts;
            folders += *counts;
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path).then(a.place.cmp(&b.place)));
    files.dedup_by(|a, b| a.path == b.path && a.place == b.place);
    unclassified.sort();
    unclassified.dedup();
    gaps.sort();
    gaps.dedup();
    if let Some(first) = gaps.first() {
        let more = match gaps.len() {
            1 => String::new(),
            n => format!(" ({} more)", n - 1),
        };
        diagnostics.push(Diagnostic::warning(
            &code::READS_PARTIAL,
            format!("the read audit is incomplete. {first}{more}. The list may miss files"),
        ));
    }
    let report = Report {
        target,
        run: Ran {
            exit_code: run["exit_code"].as_u64(),
            status: run["targets"][0]["status"].as_str().map(str::to_owned),
        },
        complete: gaps.is_empty(),
        folders,
        roots,
        discovery_truncated: audits.iter().any(|audit| audit.discovery_truncated),
        lost_events: audits.iter().any(|audit| audit.lost_events),
        protected: audits.iter().map(|audit| audit.protected).sum(),
        lines: lines::lines(loaded, &files),
        unsaid: super::steps::unsaid(loaded, target),
        files,
        unclassified,
        gaps,
    };
    let summary = super::summary(loaded);
    Ok(Outcome::new()
        .text(text(&report))
        .field("summary", &summary)
        .field("versions", super::versions(loaded))
        .field("reads", &report)
        .diagnostics(diagnostics)
        .next(format!("fastgate run {target}")))
}

/// The graph also names parts whose worker never handed back a report.
fn missing_parts(loaded: &Loaded, target: &str, audits: &[Audit]) -> Vec<String> {
    let Some(expected) = loaded.config.graph.leaves(target) else {
        return vec![format!("could not verify the parts of `{target}`")];
    };
    let reported: BTreeSet<_> = audits.iter().map(|a| a.target.as_str()).collect();
    expected
        .iter()
        .map(|leaf| leaf.id.run_name())
        .filter(|name| !reported.contains(name))
        .map(|name| format!("no read audit was reported for `{name}`"))
        .collect()
}

/// Why nothing was watched: the first audit's reason, or what the run itself said.
fn unwatched(
    target: &str,
    run: &Value,
    audits: &[Audit],
    mut diagnostics: Vec<Diagnostic>,
) -> Failure {
    let said = run["diagnostics"].as_array().into_iter().flatten();
    let cause = said
        .filter(|d| d["severity"] == "error")
        .find_map(|d| d["cause"].as_str());
    let why = match (audits.iter().find_map(|a| a.unwatched.as_deref()), cause) {
        (Some(why), _) | (None, Some(why)) => why.to_owned(),
        (None, None) => "the run reported no target it watched".to_owned(),
    };
    diagnostics.push(Diagnostic::error(
        &code::READS_UNWATCHED,
        format!("the reads of `{target}` were not watched: {why}"),
    ));
    Failure(diagnostics)
}

fn text(report: &Report<'_>) -> String {
    let target = report.target;
    let status = report.run.status.as_deref().unwrap_or("not judged");
    let mut text = format!("ran `{target}` once ({status}) under a watch of the whole checkout\n");
    let folders = report.folders;
    let qualifier = if report.discovery_truncated {
        "at least "
    } else {
        ""
    };
    text.push_str(&format!(
        "listed {qualifier}{} folders, {qualifier}{} eligible, {} watched, events lost {}\n",
        folders.listed,
        folders.eligible,
        folders.watched,
        if report.lost_events { "yes" } else { "no" }
    ));
    if report.protected > 0 {
        text.push_str(&format!(
            "{} protected file(s) were opened. Their names and config suggestions are withheld.\n",
            report.protected
        ));
    }
    if !report.unclassified.is_empty() {
        text.push_str("Opened files whose place in the input key is unknown:\n");
        for path in &report.unclassified {
            text.push_str(&format!("  {path}\n"));
        }
    }
    if report.complete && report.files.is_empty() && report.protected == 0 {
        text.push_str(&format!(
            "`{target}` opened no uncounted file that existed at launch\n"
        ));
    } else if !report.files.is_empty() {
        let count = report.files.len();
        let noun = if count == 1 { "file" } else { "files" };
        text.push_str(&format!(
            "`{target}` opened {count} {noun} outside its declared inputs at launch\n"
        ));
        let mut eligible = false;
        for file in &report.files {
            eligible |= file.counted_on_linux;
            text.push_str(&format!("  {}  {}\n", file.path, kind(file)));
        }
        let programs = report.files.iter().filter(|file| file.program);
        text.extend(programs.map(|program| uncounted(target, program)));
        if eligible {
            use crate::runview::model::human::count;
            use fastgate_reuse::observe::{FOLDERS, WIDE};
            text.push_str(&format!(
                "Linux can count an eligible read only if the run observes it. An ordinary run can watch up to {} folders. This audit can watch up to {} folders.\n",
                count(FOLDERS), count(WIDE)
            ));
        }
    }
    let mut file = None;
    for line in &report.lines {
        if file != Some(&line.file) {
            file = Some(&line.file);
            text.push_str(&format!(
                "\nto count them on every system, commit these lines in {}:\n",
                line.file.display()
            ));
        }
        let header = match &line.section {
            Some(section) => format!("[{section}]"),
            None => "# at the top of the file, above its first [table]".to_owned(),
        };
        text.push_str(&format!("\n{header}\n{}\n", line.line));
    }
    if !report.files.is_empty() && !report.unsaid.is_empty() {
        let steps: Vec<_> = report.unsaid.iter().map(|s| format!("`{s}`")).collect();
        text.push_str(&format!(
            "\nthe watch began before the steps, and {} names no `inputs`. Name what a step reads \
             in its `inputs` instead: they count for every target that needs it\n",
            steps.join(", ")
        ));
    }
    text.push_str(&format!(
        "\na file another program opened while `{target}` ran shows up here too, because the \
         kernel does not say which program opened a file\n"
    ));
    text
}

/// What it means that nothing counts the `program`, which `target` opened.
fn uncounted(target: &str, program: &Found) -> String {
    let (who, line) = match &program.place {
        Some(place) => (place.name.as_str(), ". The `reads` line below counts it"),
        None => (target, ""),
    };
    format!(
        "`{who}` opened the program `{}`, and nothing counts it: after a new build of the program, \
         the old pass still answers{line}\n",
        program.path
    )
}

/// What kind of file `file` is, in words.
fn kind(file: &Found) -> &'static str {
    match (&file.place, file.git, file.counted_on_linux) {
        (None, ..) => "outside the project's folder, so no line in its config can name it",
        _ if file.program => "a program in Cargo's build folder",
        (Some(_), "ignored", true) => "ignored by Git, eligible for automatic tracking on Linux",
        (Some(_), "ignored", false) => "ignored by Git, and no run watches it",
        (Some(place), ..) if place.key == "include" => {
            "listed by Git, in a boundary whose filters leave it out"
        }
        (Some(_), ..) => "listed by Git, outside the target's boundaries",
    }
}

#[cfg(test)]
mod tests;
