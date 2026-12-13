//! Everything fastgate knows about `dotnet test`, behind the run's `Language` hook. The CLI registers
//! [`Dotnet`] with the run. It has no runner yet, so the config loader refuses its targets.

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::Language;
use fastgate_workspace::config::{Run, SuiteTool};

/// The language of a .NET solution's tests.
pub struct Dotnet;

impl Language for Dotnet {
    fn runs(&self, run: &Run) -> bool {
        run.kind
            .suite()
            .is_some_and(|suite| matches!(suite.tool, SuiteTool::Dotnet { .. }))
    }

    fn runner<'a>(
        &'a self,
        _run: &'a Run,
        _schedule: Schedule<'a>,
    ) -> Option<Box<dyn Runner + 'a>> {
        None
    }
}
