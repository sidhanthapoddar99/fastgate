//! Everything fastgate knows about `dotnet test`: which solution or project a target runs, the
//! runner that starts it once and reads each test from the reports of its modules, and what a pass
//! of the target depends on beside the checkout's files. The CLI registers [`Dotnet`] with the run.

mod pass;
mod project;
mod runner;
mod sdk;

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, PassInputs, Setting};
use fastgate_workspace::config::{Run, Suite, SuiteTool};
use runner::DotnetRunner;
use std::collections::BTreeMap;
use std::path::Path;

/// Names the files that the SDK reads at the end of each project, with `;` between them.
const AFTER_SDK: &str = "AfterMicrosoftNETSdkTargets";

/// The language of a .NET solution's tests.
pub struct Dotnet;

impl Language for Dotnet {
    fn runs(&self, run: &Run) -> bool {
        suite(run).is_some()
    }

    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        let suite = suite(run)?;
        Some(Box::new(DotnetRunner { suite }))
    }

    fn setting(&self, name: &str) -> Option<Setting> {
        let unopened = pass::NUGET_ABOVE.contains(&name);
        let read = pass::ABOVE.contains(&name).then_some(Setting::Read);
        read.or(unopened.then_some(Setting::Unopened))
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        _ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        suite(run)?;
        Some(pass::inputs(root, run.cwd.as_deref().unwrap_or(root), env))
    }
}

fn suite(run: &Run) -> Option<&Suite> {
    let dotnet = |suite: &&Suite| matches!(suite.tool, SuiteTool::Dotnet { .. });
    run.kind.suite().filter(dotnet)
}
