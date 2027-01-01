//! What `?` says on the Runs page: why something of the selected run is not known, and what the
//! page's words mean.

use super::Counted;
use super::row::Row;
use crate::cx::Cx;
use crate::fmt;
use crate::model::totals::outcomes;
use crate::pages::Copied;
use crate::pages::opened::facts;
use fastgate_status::{CommandRun, TargetCost};

pub(super) const ABOUT: &str = "One row is one command, such as one `fastgate gate`, newest first. What runs and waits now \
     stands in a box of its own on top. Every bar has the same length, so it shows what a run \
     spent its time on, and the number beside it says how long that was. A run that broke says \
     there what broke.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Running and waiting",
        "What goes on now, and what waits in line. A run that ends goes to the list under it. \
         The key numbers count only runs that ended, and the days and `n` change only their list.",
    ),
    (
        "Result",
        "✓ passed, ✗ failed, ! could not run, – someone stopped it. A second ! means that files \
         changed while it ran, so its result is for older code.",
    ),
    (
        "Whole time",
        "From the command to its verdict. ▲ means at least a quarter and a second longer than \
         usual for the same command. The wait in line is in the number and not in the mark, \
         because it says how busy the computer was.",
    ),
    (
        "Built, tested",
        "Checks run side by side. Each moment counts once: as building while anything builds, as \
         testing when only tests or checks run.",
    ),
    (
        "Usual time",
        "The middle one: half of the runs are faster. A row takes passed runs of the same \
         checks, without their wait in line. The key number takes the whole time of every run of \
         the range that came to a result, so it changes with what was run and with the waits.",
    ),
    (
        "Its bar",
        "What the run spent its time on. For one that broke, how many of its tests failed and \
         why. ╌ is time that nobody can split, because the run was stopped.",
    ),
    (
        "here",
        "Searched with `/`, this word finds the runs of the worktree you are in.",
    ),
    (
        "By",
        "Who started it: an agent such as Claude Code, you at a terminal, a CI server or a \
         script. Searched with `/`, the name finds its runs.",
    ),
    (
        "Reused",
        "Test groups whose earlier pass still counts, because no declared input had changed.",
    ),
    (
        "Tests not repeated",
        "How long the reused checks took when they last ran. Checks run side by side, so a run \
         of several checks gets shorter by less.",
    ),
    (
        "Wrote",
        "What the checks wrote to the disk. + means that some of it was not measured.",
    ),
];

pub(in crate::pages) fn ahead(n: u64) -> String {
    match n {
        1 => "1 run is dated after today, because the clock was ahead. It is not counted.".into(),
        n => format!(
            "{} runs are dated after today, because the clock was ahead. They are not counted.",
            fmt::number(n)
        ),
    }
}

/// A name and its text each.
pub(super) fn explain(
    cx: &Cx<'_>,
    of_row: Option<(&Row, &CommandRun)>,
    counted: &Counted,
) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    if let Some((row, run)) = of_row {
        for (name, text) in of_run(row, run) {
            say(name, text);
        }
    }
    if let Ok(c) = cx.commands() {
        if let Some(text) = the_list(counted) {
            say("The list", text);
        }
        let window = cx.range().window();
        let stopped = outcomes(c, cx.scope.project(), window).interrupted;
        if stopped > 0 {
            let text = format!(
                "{} by someone. The key number counts only runs that came to a result.",
                fmt::count(stopped, "run was stopped", "runs were stopped")
            );
            say("Stopped runs", text);
        }
        if c.ahead > 0 {
            say("The clock", ahead(c.ahead));
        }
    }
    said
}

/// How many runs the list leaves out. `None` when it has them all.
fn the_list(n: &Counted) -> Option<String> {
    n.cut().then(|| {
        format!(
            "{} of {} of the range. A list holds the newest {} of all projects, and the key \
             numbers count every one.",
            fmt::number(n.shown),
            fmt::count(n.counted, "run", "runs"),
            fmt::count(n.listed, "run", "runs"),
        )
    })
}

fn of_run(row: &Row, run: &CommandRun) -> Vec<(&'static str, String)> {
    let mut said = Vec::new();
    if let Some(edited) = &run.edited {
        said.push(("Files changed", edited.clone()));
    }
    if let Some(why) = run.parts.why() {
        said.push(("Its time", format!("unknown: {why}")));
    }
    let wrote = |t: &TargetCost| t.writes.why().map(str::to_owned);
    said.extend(missing(run, wrote).map(|why| ("What it wrote", why)));
    let busy = |t: &TargetCost| t.cpu.why().map(str::to_owned);
    said.extend(missing(run, busy).map(|why| ("Its threads", why)));
    if facts::peak(run).is_none() && !run.targets.is_empty() {
        said.push(("Its memory", "unknown: no check measured it.".into()));
    }
    said.push(("Its usual time", usual(row)));
    if let Some(why) = run
        .wait_reason
        .as_ref()
        .filter(|_| run.parts.read().is_some_and(|p| p.waited_ms > 0))
    {
        said.push(("Why it waited", why.clone()));
    }
    if let Copied::Text {
        note: Some(note), ..
    } = Copied::run(run, None)
    {
        said.push(("Run it again", note));
    }
    said
}

fn usual(row: &Row) -> String {
    match row.usual_ms {
        Some(usual) => format!(
            "{}: the middle of the listed runs that passed with the same checks, without their \
             wait in line.",
            fmt::took(usual)
        ),
        None => "not known yet: it needs 3 listed runs that passed with the same checks.".into(),
    }
}

/// Which targets did not measure something, and the first reason.
fn missing(run: &CommandRun, why: impl Fn(&TargetCost) -> Option<String>) -> Option<String> {
    let gone: Vec<(&str, String)> = run
        .targets
        .iter()
        .filter_map(|t| Some((t.target.as_str(), why(t)?)))
        .collect();
    let (_, first) = gone.first()?;
    let names: Vec<&str> = gone.iter().map(|(name, _)| *name).collect();
    Some(format!("unknown for {}: {first}", names.join(", ")))
}
