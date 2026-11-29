//! `fast-gate run`: run targets through their runners, judge every case on its own time against its
//! budget, reconcile the results with what was selected, and keep the times in the home's store.

use super::load_args::{BUDGET_VAR, CONFIG_VAR, HOME_VAR, TIER_VAR, load_args};
use crate::frame::spec::EnvVar;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::runview::output::{self, Shown};
use crate::runview::progress::Progress;
use crate::runview::{self, Picked};
use crate::selection;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_home::{Area, Home, ProjectId};
use fast_gate_run::guard::{GUARD_ENV, Guard};
use fast_gate_run::machine::{NoQueue, Seen};
use crate::frame::usage_error::quote;
use fast_gate_run::contract::Filter;
use fast_gate_run::session::{self, Report, Request};
use fast_gate_timings::{CaseRow, KEEP_RUNS, RunRow, TargetRow};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SPEC: Spec = Spec {
    name: "run",
    group: Group::Start,
    command,
    run,
    docs: &[Doc {
        path: "run",
        examples: &[
            Example {
                run: "fast-gate run",
                does: "The full run: every default target, each case judged against its budget",
            },
            Example {
                run: "fast-gate run --changed HEAD~1 --config fast-gate.toml --tier heavy --budget 1m --filter t",
                does: "The cases whose name holds `t` in the targets the changes since the commit before HEAD reach, from a named project file with options set over it",
            },
            Example {
                run: "fast-gate run t --case t --max-output 20 --quiet",
                does: "One case by its whole ID, as a failure's rerun line names it, with at most 20 lines of failures and only the summary",
            },
        ],
        failing: &[
            Example {
                run: "fast-gate run --changed main",
                does: "Exit 3: nothing changed since main, so nothing was checked",
            },
            Example {
                run: "fast-gate run no-such-target",
                does: "Exit 2: no target has that name",
            },
            Example {
                run: "fast-gate run t --filter no-such-case",
                does: "Exit 2: no case name holds that text; the closest names are listed",
            },
        ],
        related: &["plan", "times"],
        exit_codes: &[
            (0, "every selected case passed within its budget, or every changed path is ignored"),
            (1, "a case failed, ran over its budget, or a target's build failed"),
            (2, "a config error, an unknown target or ref, or a --filter or --case that matches no case"),
            (3, "a selected case has no result, a report is missing, a case is unjudged, or nothing changed"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/run.json")),
        env: None,
    }],
    env: RUN_VARS,
};

/// The config's variables and the guard's.
const RUN_VARS: &[EnvVar] = &[
    HOME_VAR,
    CONFIG_VAR,
    TIER_VAR,
    BUDGET_VAR,
    EnvVar {
        name: GUARD_ENV,
        meaning: "the memory guard: `required`, or `off` on a machine with no user systemd, such as CI",
        default: Some("required"),
    },
];

fn command() -> Command {
    Command::new("run")
        .about("Run the selected targets and judge every test case")
        .long_about(
            "Run targets through their runners: named ones, the ones changes since a ref reach, or \
             every default target. Every case is judged on its own time against its target's \
             budget, and the results are reconciled with the cases the runner listed, so a case \
             with no result is never a pass. Each case's time goes into the home's store for \
             `plan`, `times` and slowest-first order. The full output of each target is in its log.",
        )
        .arg(
            Arg::new("targets")
                .value_name("TARGET")
                .num_args(0..)
                .conflicts_with("changed")
                .help("Targets to run by name, opt-in ones included [default: every default target]"),
        )
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .help("Run the targets the changes since the merge base of REF and HEAD reach [default: none]"),
        )
        .arg(
            Arg::new("filter")
                .long("filter")
                .value_name("TEXT")
                .help("Run only the cases whose name holds TEXT; one that matches none is an error [default: every case]"),
        )
        .arg(
            Arg::new("case")
                .long("case")
                .value_name("ID")
                .conflicts_with("filter")
                .help("Run only the case with this whole ID, as a failure's rerun names it [default: every case]"),
        )
        .arg(
            Arg::new("max-output")
                .long("max-output")
                .value_name("LINES")
                .value_parser(clap::value_parser!(usize))
                .default_value("30")
                .help("The most lines of failures shown; the logs hold the rest"),
        )
        .arg(
            Arg::new("quiet")
                .long("quiet")
                .action(ArgAction::SetTrue)
                .help("Print only the summary"),
        )
        .args(load_args())
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let guard = Guard::parse(std::env::var(GUARD_ENV).ok().as_deref())?;
    let loaded = selection::load(m)?;
    let picked = pick(&loaded, m)?;
    let max_output = m.get_one::<usize>("max-output").copied().unwrap_or(30);
    let filter = match (m.get_one::<String>("filter"), m.get_one::<String>("case")) {
        (Some(t), _) => Some(Filter::Holds(t.clone())),
        (_, Some(id)) => Some(Filter::Case(fast_gate_run::CaseId(id.clone()))),
        _ => None,
    };
    let rerun = std::iter::once("fast-gate run".to_owned())
        .chain(crate::commands::load_args::given(m).iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ");
    let quiet = m.get_flag("quiet");
    let (home, project) = runview::home_and_project(&loaded)?;
    let run_id = new_run_id();
    let (runs, _) = home.project_dir(Area::Runs, &project)?;
    let run_dir = runs.join(&run_id);
    std::fs::create_dir_all(&run_dir).map_err(|e| {
        Diagnostic::error(&code::CANNOT_START, format!("{} could not be created: {e}", run_dir.display()))
    })?;
    let mut diags = loaded.warnings.clone();
    diags.extend(home.warnings().iter().cloned());
    let nothing = nothing_to_run(&picked);
    let report = match nothing {
        Some(why) => early(&picked, why, &mut diags),
        None => {
            // The slow-first order only saves time, so a history that cannot be read is a
            // warning and the run goes on in the runner's own order.
            let priorities = runview::priorities(&home, &project, &picked.targets)
                .unwrap_or_else(|d| {
                    diags.push(Diagnostic { severity: fast_gate_diag::Severity::Warning, ..*d });
                    Default::default()
                });
            let mut progress = Progress::new(ctx.json, quiet);
            let req = Request {
                root: &loaded.root,
                config: &loaded.config,
                targets: &picked.targets,
                dir: &run_dir,
                run_id: &run_id,
                filter: filter.as_ref(),
                priorities: &priorities,
                machine: &NoQueue,
                threads: u32::MAX,
                guard,
            };
            // The commit the run tests, read beside the run, so its git calls add no time.
            let root = loaded.root.clone();
            let head = std::thread::spawn(move || {
                fast_gate_git::Repo::open(&root).and_then(|r| r.head()).ok().flatten()
            });
            let report = session::run(&req, &mut |e| progress.event(e))?;
            let commit = head.join().ok().flatten();
            if let Err(d) = record(&home, &project, (&loaded.root, commit), &run_id, &report) {
                diags.push(Diagnostic { severity: fast_gate_diag::Severity::Warning, ..*d });
            }
            report
        }
    };
    diags.extend(report.diagnostics.iter().cloned());
    diags.extend(report.targets.iter().flat_map(|t| t.diagnostics.iter().cloned()));
    let shown = Shown {
        picked: &picked,
        report: &report,
        run_id: &run_id,
        run_dir: &run_dir,
        max_output,
        quiet,
        rerun: &rerun,
    };
    Ok(output::outcome(&shown).field("root", &loaded.root).diagnostics(diags))
}

fn pick(loaded: &Loaded, m: &ArgMatches) -> Result<Picked, Failure> {
    let names: Vec<String> = m
        .get_many::<String>("targets")
        .map(|v| v.cloned().collect())
        .unwrap_or_default();
    if !names.is_empty() {
        return runview::named(loaded, &names);
    }
    let compiled = &loaded.compiled;
    if let Some(reference) = m.get_one::<String>("changed") {
        let made = super::plan::changed(loaded, compiled, reference)?;
        return Ok(runview::from_plan(loaded, &made.plan, made.header, made.base));
    }
    let plan = fast_gate_select::full(compiled)?;
    Ok(runview::from_plan(loaded, &plan, "every default target".into(), None))
}

/// Why a run has no target to run, when it has none: `Some(None)` when every changed path is
/// ignored, which passes, `Some(Some(why))` otherwise. A run that selects nothing has checked
/// nothing, so it never passes on any other ground.
fn nothing_to_run(picked: &Picked) -> Option<Option<String>> {
    match picked.early_exit {
        Some(0) => Some(None),
        Some(_) => Some(Some("no path changed, so no target was selected".to_owned())),
        None if picked.targets.is_empty() => Some(Some(format!(
            "no target was selected; {} left out, each named in left_out",
            picked.left_out.len()
        ))),
        None => None,
    }
}

/// The report of a run with no target to run: a pass when every changed path is ignored, and
/// could-not-run, for the reason `why`, otherwise.
fn early(picked: &Picked, why: Option<String>, diags: &mut Vec<Diagnostic>) -> Report {
    if let Some(why) = why {
        diags.push(Diagnostic::error(
            &code::NOTHING_TO_CHECK,
            format!("{}: {why}", picked.header),
        ));
    }
    Report {
        targets: Vec::new(),
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "none".into(),
        seen: Seen::default(),
        diagnostics: Vec::new(),
    }
}

/// A run ID no other run takes: the start time in milliseconds and this process's ID.
fn new_run_id() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("{ms}-{}", std::process::id())
}

/// Keeps the run's times in the home's store.
fn record(
    home: &Home,
    project: &ProjectId,
    (root, commit): (&Path, Option<String>),
    run_id: &str,
    report: &Report,
) -> fast_gate_diag::Result<()> {
    let started_ms = run_id
        .split('-')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let run = RunRow {
        id: run_id.to_owned(),
        project: project.as_str().to_owned(),
        started_ms,
        commit,
        worktree: path_text(root),
        width: report.width,
        load_max: report.seen.load_max,
        over_full: report.seen.over_full,
        fast_gate: env!("CARGO_PKG_VERSION").to_owned(),
        filter: report.filter.clone(),
    };
    let targets: Vec<TargetRow> = report
        .targets
        .iter()
        .map(|t| TargetRow {
            target: t.name.clone(),
            status: t.status.name().to_owned(),
            wall: t.wall,
            tool: t.tool.clone(),
            peak_bytes: t.peak_bytes,
            peak_scope: Some(t.peak_scope.to_owned()),
            log: Some(path_text(&t.log)),
        })
        .collect();
    let cases: Vec<CaseRow> = report
        .targets
        .iter()
        .flat_map(|t| t.cases.iter().flat_map(|c| attempts(&t.name, c)))
        .collect();
    let mut store = fast_gate_home::Store::open(home)?;
    fast_gate_timings::record(&mut store, &run, &targets, &cases, KEEP_RUNS)
}

/// One row per attempt of a case: each earlier one failed, the last has the case's own status.
fn attempts(target: &str, c: &fast_gate_run::verdict::Judged) -> Vec<CaseRow> {
    let row = |attempt: usize, status: &str, duration| CaseRow {
        target: target.to_owned(),
        case_id: c.result.id.0.clone(),
        attempt: u32::try_from(attempt).unwrap_or(u32::MAX),
        status: status.to_owned(),
        duration,
        cpu: None,
        peak_bytes: None,
    };
    let mut rows: Vec<CaseRow> = c
        .result
        .earlier
        .iter()
        .enumerate()
        .map(|(i, d)| row(i + 1, "failed", *d))
        .collect();
    rows.push(row(rows.len() + 1, status_name(c.status), c.result.duration));
    rows
}

fn status_name(s: fast_gate_run::CaseStatus) -> &'static str {
    use fast_gate_run::CaseStatus as S;
    match s {
        S::Passed => "passed",
        S::Failed => "failed",
        S::NotRun => "not_run",
        S::Unjudged => "unjudged",
    }
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_reads_every_config_variable() {
        let names: Vec<_> = super::RUN_VARS.iter().map(|v| v.name).collect();
        for v in crate::commands::load_args::CONFIG_VARS {
            assert!(names.contains(&v.name), "{}", v.name);
        }
    }

    use super::*;
    use fast_gate_run::verdict::Judged;

    #[test]
    fn a_plan_with_no_target_never_passes_unless_every_path_was_ignored() {
        let picked = |targets: Vec<String>, early_exit| Picked {
            targets,
            header: "h".into(),
            left_out: Vec::new(),
            early_exit,
            base: None,
        };
        assert_eq!(nothing_to_run(&picked(Vec::new(), Some(0))), Some(None));
        assert!(matches!(nothing_to_run(&picked(Vec::new(), Some(3))), Some(Some(_))));
        assert!(matches!(nothing_to_run(&picked(Vec::new(), None)), Some(Some(_))));
        assert_eq!(nothing_to_run(&picked(vec!["t".into()], None)), None);
    }
    use fast_gate_run::{CaseId, CaseResult, CaseStatus, Reported};
    use std::time::Duration;

    #[test]
    fn each_attempt_of_a_retried_case_is_a_row_of_its_own() {
        let mut result = CaseResult::new(CaseId("s x".into()), Reported::Passed, None);
        result.earlier = vec![Some(Duration::from_millis(5)), None];
        let c = Judged {
            result,
            status: CaseStatus::Passed,
            why: None,
        };
        let rows: Vec<(u32, String)> = attempts("t", &c)
            .into_iter()
            .map(|r| (r.attempt, r.status))
            .collect();
        assert_eq!(
            rows,
            [(1, "failed".into()), (2, "failed".into()), (3, "passed".into())]
        );
    }
}

