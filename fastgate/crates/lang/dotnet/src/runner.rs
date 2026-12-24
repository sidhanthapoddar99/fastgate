//! Runs a target with one start of `dotnet test`, which builds the projects and spreads the test
//! modules over as many places as the run was granted.

mod errors;
mod modules;
mod report;
mod start;

use crate::project::{Project, starts_modules};
use fastgate_diag::Diagnostic;
use fastgate_run::CaseId;
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, Listing, ResultSink, RunCtx, Runner, ToolObservation,
};
use fastgate_run::session::Phase;
use fastgate_workspace::config::{Suite, SuiteTool};
use modules::Modules;
use start::Start;
use std::path::Path;

pub(crate) struct DotnetRunner<'a> {
    pub suite: &'a Suite,
}

impl Runner for DotnetRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        self.run(ctx, filter, sink)
            .unwrap_or_else(|fault| Executed::stopped(*fault))
    }

    /// The arguments of a theory can come from data that the tests make.
    fn recalls(&self, _: (&Path, &str), filter: &Filter, case: &CaseId, _: bool) -> Option<bool> {
        filter.takes_always(case, '(')
    }
}

impl DotnetRunner<'_> {
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let stop = |why: String| stopped(ctx, &why);
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let project = Project::find(cwd, self.named().0).map_err(stop)?;
        let temp = ctx.scratch.producer();
        let temp = temp.map_err(|e| stop(format!("no folder for its reports: {e}")))?;
        let width = fastgate_run::width::test_width(self.suite.parallel, ctx.width);
        let mut start = Start::new(ctx, cwd, temp.path(), width);
        let version = start.version()?;
        let (words, no_report) = if starts_modules(cwd, &version).map_err(stop)? {
            if let Some(unbuilt) = start.restore(&project)? {
                return Ok(unbuilt);
            }
            let (words, no_report) = by_modules(&project, width);
            if no_report.is_none() {
                let given = start.report_apart(temp.path());
                given.map_err(|e| stop(format!("no folder for its reports: {e}")))?;
            }
            (words, no_report)
        } else {
            (by_vstest(&project, temp.path(), width), None)
        };
        let whole = CaseId(ctx.target.to_owned());
        if no_report.is_some() && filter.is_some_and(|filter| !filter.matches(&whole)) {
            return Ok(Executed::new(Listing::Cases(vec![whole]), None, Vec::new()));
        }
        let heard = start.test(&self.command(words))?;
        let mut executed = match no_report {
            None => report::executed(ctx, temp.path(), heard, filter, sink),
            Some(why) => report::one_case(ctx, heard, &why, sink),
        };
        executed.tool = ToolObservation::Read(format!(".NET SDK {version}"));
        Ok(executed)
    }

    /// The file and the configuration that the target names.
    fn named(&self) -> (Option<&str>, Option<&str>) {
        match &self.suite.tool {
            SuiteTool::Dotnet {
                project,
                configuration,
            } => (project.as_deref(), configuration.as_deref()),
            _ => unreachable!("only a .NET target gets this runner"),
        }
    }

    /// The whole command, with the target's own words last, because some of them end the options.
    fn command(&self, words: Vec<String>) -> Vec<String> {
        let mut argv = vec!["dotnet".to_owned(), "test".to_owned()];
        argv.extend(words);
        if let Some(configuration) = self.named().1 {
            argv.extend(["--configuration".to_owned(), configuration.to_owned()]);
        }
        argv.extend_from_slice(&self.suite.args);
        argv
    }
}

fn by_vstest(project: &Project, folder: &Path, width: u32) -> Vec<String> {
    vec![
        project.file.display().to_string(),
        "--logger".to_owned(),
        "trx".to_owned(),
        "--results-directory".to_owned(),
        folder.display().to_string(),
        format!("-m:{width}"),
        "-nologo".to_owned(),
    ]
}

/// The words for Microsoft.Testing.Platform, and why its modules write no report if they do not.
fn by_modules(project: &Project, width: u32) -> (Vec<String>, Option<String>) {
    let kind = match project.solution {
        true => "--solution",
        false => "--project",
    };
    let mut words = vec![
        kind.to_owned(),
        project.file.display().to_string(),
        "--max-parallel-test-modules".to_owned(),
        width.to_string(),
    ];
    let why = match Modules::of(project).and_then(|modules| modules.flag()) {
        Ok(Some(flag)) => {
            words.push(flag.to_owned());
            return (words, None);
        }
        Ok(None) => "not every test project can write one".to_owned(),
        Err(why) => format!("whether each can is not known: {why}"),
    };
    (words, Some(why))
}

fn stopped(ctx: &RunCtx<'_>, why: &str) -> Box<Diagnostic> {
    ctx.cannot_start(why).boxed()
}
