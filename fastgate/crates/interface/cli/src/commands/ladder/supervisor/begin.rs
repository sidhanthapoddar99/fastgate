//! What a gate tells and looks up before it asks for its turn.

use super::{Coordinator, Earlier};
use crate::commands::cache::daily::AfterAnswer;
use crate::commands::ladder::{
    ground::Ground,
    limits,
    plan::Selection,
    report::{NotAsked, Report},
};
use crate::frame::spec::Failure;
use crate::runview;
use fastgate_diag::Diagnostic;
use fastgate_queue::launch::Interrupt;

impl Coordinator<'_, '_> {
    /// Tells what is known before the gate runs, and runs it.
    pub(super) fn begin(
        &self,
        (selection, ground): (&Selection, Ground),
        held: (Earlier, &Interrupt),
        report: &mut Report,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<Option<Earlier>, Failure> {
        let (inputs, asked) = (self.inputs, self.asked);
        let tests = selection.tests.as_ref().ok();
        let binding = limits::bind(&inputs.binding(tests)?, asked, self.admission.cap);
        let empty = runview::named(&inputs.loaded, &[])?;
        let targets = tests.map_or(&[][..], |picked| &picked.targets);
        warnings.extend(crate::selection::boundaries::warnings(
            &inputs.loaded,
            targets,
            Some(inputs.tracked()),
            || Ok(&inputs.repo),
        )?);
        warnings.extend(inputs.hidden_change());
        warnings.extend(
            tests
                .iter()
                .flat_map(|picked| picked.warnings.iter().cloned()),
        );
        report.no_tool = inputs.no_tool(asked);
        report.not_asked = NotAsked::of(inputs.not_asked(asked, tests));
        let (ctx, loaded) = (self.ctx, &inputs.loaded);
        let advice = crate::commands::insights::asked(ctx, loaded);
        AfterAnswer::leave(ctx, loaded, targets, (self.home, self.project), advice);
        let picked = (tests.unwrap_or(&empty), tests.is_some());
        self.run(picked, (binding, ground), held, report, warnings)
    }
}
