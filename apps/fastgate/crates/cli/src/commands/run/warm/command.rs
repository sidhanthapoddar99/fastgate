//! Compare whole commands, and publish an actual passing run from a qualified scope.

use super::{
    Execution, Mode, Tool, credit,
    scope::{Attempt, ComparisonResult, Earn, Evidence},
};
use crate::commands::run::{
    machine::{self, Work},
    report_directory,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{
    self,
    output::{self, Shown},
};
use fastgate_config::{Loaded, Run, RunKind};
use fastgate_diag::Diagnostic;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::Queue;
use fastgate_run::session::Report;
use std::{fmt::Write, io, time::Duration};

pub(in crate::commands::run) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<Diagnostic>,
    work: Work<'_>,
    mode: Option<Mode>,
) -> Result<Outcome, Failure> {
    let Some((mode, comparison)) = mode.zip(Comparison::new(&work)) else {
        return machine::launch(ctx, home, queue, warnings, work);
    };
    let scoped = comparison.execution();
    let started = scoped.identity();
    let context = Context {
        ctx,
        home,
        project: work.project,
    };
    let evidence = (mode == Mode::Credit).then(|| Evidence::take(&scoped, comparison.target, None));
    let sample = evidence.is_some() && credit::sample();
    let attempt = if !sample && let Some(Ok(evidence)) = &evidence {
        scoped.try_credited(home, work.project, evidence, |result, proof| {
            Ok(result.exit == 0 && proof.is_empty())
        })
    } else {
        Ok(Attempt::Cold(None))
    };
    if let Ok(Attempt::Pass(result)) = attempt {
        return publish(ctx, home, &work, warnings, result, &comparison);
    }
    let mut outcome = machine::launch(ctx, home, queue, warnings, work)?;
    comparison.annotate(context, &mut outcome, |cold| {
        cold.compare(&context, &scoped, started, evidence, attempt, sample)
    });
    Ok(outcome)
}

#[derive(Clone, Copy)]
struct Context<'a, 'b> {
    ctx: &'a Ctx<'b>,
    home: &'a Home,
    project: &'a ProjectId,
}

struct Comparison<'a> {
    loaded: &'a Loaded,
    target: &'a str,
    run: &'a Run,
    argv: &'a [String],
    tool: Tool,
}

impl<'a> Comparison<'a> {
    fn new(work: &Work<'a>) -> Option<Self> {
        let [target] = work.picked.targets.as_slice() else {
            return None;
        };
        Self::for_target(work.loaded, target, work.filter)
    }

    fn for_target(
        loaded: &'a Loaded,
        target: &'a str,
        filter: Option<&fastgate_run::contract::Filter>,
    ) -> Option<Self> {
        let run = loaded.config.runs.get(target)?;
        let RunKind::Command {
            argv,
            junit: false,
            presubmit,
            ..
        } = &run.kind
        else {
            return None;
        };
        if matches!(presubmit, Some(fastgate_config::CommandPresubmit::Smoke(_)))
            || run.budget.is_some()
            || !run.needs.is_empty()
            || !run.wrap.is_empty()
            || loaded
                .config
                .strict_target_environments
                .contains_key(target)
            || filter.is_some_and(|filter| {
                !filter.matches(&fastgate_run::command::CommandRunner::whole(target))
            })
        {
            return None;
        }
        Some(Self {
            loaded,
            target,
            run,
            argv,
            tool: Tool::target(argv)?,
        })
    }

    fn execution(&self) -> Execution<'_> {
        Execution {
            loaded: self.loaded,
            cwd: self.run.cwd.as_deref().unwrap_or(&self.loaded.root),
            env: Some(&self.run.env),
            tool: self.tool,
            argv: self.argv,
            timeout: self.run.timeout,
            width: self.run.kind.command_width().unwrap_or(2),
            native: None,
        }
    }

    fn annotate(
        &self,
        context: Context<'_, '_>,
        outcome: &mut Outcome,
        compare: impl FnOnce(Cold) -> ComparisonResult,
    ) {
        let Some(printed) = outcome.supervised_output() else {
            return;
        };
        let mut structured = context
            .ctx
            .json
            .then(|| serde_json::from_str(&printed.stdout).ok())
            .flatten();
        let Some(document) = printed.run_document.as_mut().or(structured.as_mut()) else {
            return;
        };
        let row = &document["targets"][0];
        if row["name"] != self.target || printed.signal.is_some() {
            return;
        }
        let passed = match row["status"].as_str() {
            Some("passed") if printed.exit == 0 => true,
            Some("failed") if printed.exit == 1 => false,
            _ => return,
        };
        let cold_ms = row["wall_ms"].as_f64();
        let result = compare(Cold { passed });
        document["warm_tool"] = self.report(cold_ms, &result);
        if context.ctx.json {
            printed.stdout = format!("{document:#}\n");
        } else if !printed.stdout.is_empty() {
            let _ = writeln!(
                printed.stdout,
                "  warm {}: {}",
                self.tool.name(),
                result.summary()
            );
        }
    }

    fn report(&self, cold_ms: Option<f64>, result: &ComparisonResult) -> serde_json::Value {
        serde_json::json!({
            "tool": self.tool.name(),
            "target": self.target,
            "cold_ms": cold_ms,
            "comparison": result,
        })
    }
}

struct Cold {
    passed: bool,
}

impl Cold {
    fn compare(
        self,
        context: &Context<'_, '_>,
        scope: &Execution<'_>,
        started: io::Result<String>,
        evidence: Option<io::Result<Evidence>>,
        attempt: io::Result<Attempt>,
        sample: bool,
    ) -> ComparisonResult {
        let (home, project) = (context.home, context.project);
        let verify = |checked: &super::server::Checked| Ok(self.passed == (checked.exit == 0));
        let evidence = match evidence {
            Some(Ok(evidence)) => evidence,
            Some(Err(error)) => {
                return ComparisonResult::Unavailable {
                    why: error.to_string(),
                };
            }
            None => return scope.compare(home, project, started, verify),
        };
        if let Ok(Attempt::Cold(Some(checked))) = attempt {
            return scope.after_fallback(home, project, &evidence, &checked, verify);
        }
        let proof = credit::Proof {
            identity: evidence.identity.clone(),
            bytes: Vec::new(),
        };
        scope.compare_with(
            home,
            project,
            started,
            Some(Earn {
                evidence: &evidence,
                proof: &proof,
                sample,
            }),
            verify,
        )
    }
}

fn publish(
    ctx: &Ctx<'_>,
    home: &Home,
    work: &Work<'_>,
    warnings: Vec<Diagnostic>,
    result: ComparisonResult,
    comparison: &Comparison<'_>,
) -> Result<Outcome, Failure> {
    let ComparisonResult::Used { warm_ms, .. } = result else {
        unreachable!("credited pass")
    };
    if let Some(live) = ctx.live {
        live.serial();
    }
    let dir = report_directory(home, work.project, work.run_id, None)?;
    let log = format!("{}.log", comparison.target);
    dir.replace(&log, format!("{}\n", result.summary()).as_bytes())
        .map_err(|why| machine::output_fault(io::Error::other(why)))?;
    let report = passing_report(work, comparison, dir.path().join(log), warm_ms);
    let shown = Shown {
        cache_notes: work.cache_notes,
        explain_cache: work.explain_cache,
        picked: work.picked,
        report: &report,
        run_id: work.run_id,
        run_dir: dir.path(),
        max_output: work
            .matches
            .and_then(|args| args.get_one::<usize>("max-output"))
            .copied()
            .unwrap_or(30),
        quiet: work.quiet,
        rerun: work.rerun,
    };
    let timing =
        runview::record::Pending::from_report(work.run_id, work.commit, work.started, &report);
    runview::record::defer(
        ctx.live,
        home,
        work.project,
        &work.loaded.root,
        vec![timing],
    );
    let mut outcome = output::outcome(&shown);
    if !ctx.json && !ctx.live.is_some_and(|live| live.headless()) {
        let text = format!(
            "{}  warm {}: {}\n",
            outcome.parts().0,
            comparison.tool.name(),
            result.summary()
        );
        outcome = outcome.text(text);
    }
    Ok(outcome
        .field("root", &work.loaded.root)
        .field("warm_tool", comparison.report(None, &result))
        .diagnostics(warnings))
}

fn passing_report(
    work: &Work<'_>,
    comparison: &Comparison<'_>,
    log: std::path::PathBuf,
    millis: u64,
) -> Report {
    Report {
        no_work: None,
        targets: vec![output::whole_pass(
            comparison.target,
            log,
            Duration::from_millis(millis),
        )],
        filter: work.filter.map(|filter| filter.text().to_owned()),
        steps: Vec::new(),
        width: comparison.execution().width,
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}

#[cfg(test)]
mod tests {
    use super::Comparison;
    use fastgate_config::{Find, LoadOptions, load};

    #[test]
    fn a_budgeted_command_cannot_supply_a_warm_verdict() {
        assert!(eligible(""));
        assert!(!eligible("budget = \"300ms\"\n"));
    }

    fn eligible(budget: &str) -> bool {
        let folder = tempfile::tempdir().unwrap();
        let config = r#"
[target.views]
runner = "command"
command = ["python", "-I", "-m", "pytest", "test_views.py"]
cache-inputs = "declared"
timeout = "30s"
"#;
        std::fs::write(
            folder.path().join("fastgate.toml"),
            format!("{config}{budget}"),
        )
        .unwrap();
        let loaded = load(&LoadOptions::files_only(Find::Upward(folder.path().into()))).unwrap();
        Comparison::for_target(&loaded, "views", None).is_some()
    }
}
