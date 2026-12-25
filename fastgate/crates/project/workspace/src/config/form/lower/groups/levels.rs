//! Which level of the config decides: the nearest one that says something.

use crate::config::de::Sourced;
use crate::config::form::keys::words::Reuse;
use crate::config::form::lower::Model;
use crate::config::form::lower::out::{Out, place};

pub(crate) fn first<T, const N: usize>(
    values: [&Option<Sourced<T>>; N],
) -> Option<&Sourced<T>> {
    values.into_iter().find_map(Option::as_ref)
}

/// The words before a program. An empty list below `checks` stands for none: the project's stay out.
pub(crate) fn wrap<'a>(
    near: [&'a Option<Sourced<Vec<String>>>; 2],
    project: &'a Option<Sourced<Vec<String>>>,
) -> Option<&'a Sourced<Vec<String>>> {
    match first(near) {
        Some(near) => Some(near).filter(|near| !near.value.is_empty()),
        None => project.as_ref(),
    }
}

/// `false` is a check that always runs. `whole` for one check alone has no place in the model yet.
pub(crate) fn reuse(
    model: &mut Model<'_>,
    out: &mut Out,
    levels: [&Option<Sourced<Reuse>>; 2],
) {
    let Some(reuse) = first(levels) else {
        return;
    };
    let usual = model.form.project.value.checks.reuse.as_ref();
    match reuse.value {
        Reuse::Nothing => out.word(&["cache-inputs"], &place(reuse), "never"),
        other if usual.map(|at| at.value).unwrap_or_default() == other => {}
        _ => model.later(reuse, "`reuse` with another value than the project's"),
    }
}
