//! A command-line scope is a union of exact target names and the test targets in each named
//! boundary. A change set can narrow that union, never expand it.

use super::{Failure, Picked, from_changed, named};
use crate::selection::unseen::Sight;
use fastgate_diag::{Diagnostic, codes::run::UNKNOWN_TARGET};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::Rung;

pub(super) fn explicit(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    names: &[String],
    (changed, sight): (Option<&str>, Sight<'_>),
) -> Result<Picked, Failure> {
    let mut selected = Vec::new();
    for name in names {
        if !loaded.project.boundary.contains_key(name) {
            selected.push(name.clone());
            continue;
        }
        let old = selected.len();
        selected.extend(
            loaded
                .config
                .runs
                .keys()
                .filter(|target| {
                    crate::selection::boundaries::of(loaded, target) == Some(name.as_str())
                })
                .cloned(),
        );
        if selected.len() == old {
            let cause = format!("boundary `{name}` has no test target");
            return Err(Diagnostic::error(&UNKNOWN_TARGET, cause).into());
        }
    }
    let scope = named(loaded, &selected)?;
    let Some(base) = changed else {
        return Ok(scope);
    };
    let made = crate::commands::plan::changed(
        loaded,
        base,
        Rung::Test,
        opened.repo()?,
        (Some(&scope.targets), sight),
    )?;
    Ok(from_changed(loaded, made))
}
