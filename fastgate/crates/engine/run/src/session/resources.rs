//! Keep resource-bound commands out of the ordinary unbound launcher.
use super::{
    faulted,
    target::{In, Leaf},
};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_resources::{Journal, Owner};

pub trait ResourceGrant: Journal + Sync {
    fn owner(&self, engine: &str) -> Result<Owner, String>;
    fn cancelled(&self) -> bool;
}

fn diagnostic(t: &In<'_>, why: String) -> Diagnostic {
    Diagnostic::error(
        &CANNOT_START,
        format!(
            "target {} needs resources {}: {why}",
            t.name,
            t.run.resources.join(", ")
        ),
    )
}

pub(super) fn blocked(t: &In<'_>, why: String) -> Leaf {
    Leaf::blocked(faulted(
        t.name,
        t.dir.path().join(format!("{}.log", t.name)),
        diagnostic(t, why),
    ))
}
