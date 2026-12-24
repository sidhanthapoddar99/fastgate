//! The units of a gate's lint, typecheck and check rungs, beside the targets of its tests.

use super::{Model, Planned, Target};

impl Model {
    /// `name`, a unit of a gate's own `rung` such as Clippy on the lint rung, is left to run. Nobody
    /// plans the units, because a gate finds out only on the rung what is left there.
    pub(crate) fn unit(&mut self, rung: &str, name: &str) -> bool {
        let same = |t: &Target| t.rung.as_deref() == Some(rung) && t.plan.name == name;
        if self.targets.iter().any(same) {
            return false;
        }
        let plan = Planned {
            name: name.to_owned(),
            filter: None,
            median: None,
            cases: None,
            needs: Vec::new(),
        };
        let unit = Target::queued(plan, Some(rung.to_owned()));
        self.targets.push(unit);
        true
    }

    /// What goes by `name` now. A unit may have the name of a target or of a unit on another rung,
    /// but a rung starts only once the one before it has ended.
    pub(super) fn target(&mut self, name: &str) -> Option<&mut Target> {
        let named = |t: &Target| t.plan.name == name;
        let goes_on = |t: &Target| named(t) && t.rung.is_some() && !t.state.ended();
        let at = self.targets.iter().position(goes_on);
        let at = at.or_else(|| self.targets.iter().position(named))?;
        self.targets.get_mut(at)
    }
}
