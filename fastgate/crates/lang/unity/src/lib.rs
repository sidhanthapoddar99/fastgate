//! Everything fastgate knows about the Unity Editor's test runner, behind the run's `Language` hook. The CLI registers
//! [`Unity`] with the run. It has no runner yet, so the config loader refuses its targets.

use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::Language;
use fastgate_workspace::config::{Run, SuiteTool};

/// The language of a Unity project's tests.
pub struct Unity;

impl Language for Unity {
    fn runs(&self, run: &Run) -> bool {
        run.kind
            .suite()
            .is_some_and(|suite| matches!(suite.tool, SuiteTool::Unity { .. }))
    }

    fn runner<'a>(
        &'a self,
        _run: &'a Run,
        _schedule: Schedule<'a>,
    ) -> Option<Box<dyn Runner + 'a>> {
        None
    }
}
