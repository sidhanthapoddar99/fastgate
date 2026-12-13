//! Which packages and which top-level cases a run asks Go for.

use super::command::Options;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::CaseId;
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_workspace::config::GoTest;

/// The name Go gives the one package made of files named on its command line.
const FILES: &str = "command-line-arguments";

pub(super) struct Selection {
    pub packages: Vec<String>,
    /// The `-run` pattern, or `None` for every case.
    pub pattern: Option<String>,
}

pub(super) enum Chosen {
    Some(Selection),
    /// The filter takes no case of the target, known before any test is built.
    None(Diagnostic),
    Unknown(Diagnostic),
}

impl Selection {
    pub(super) fn of(
        go: &GoTest,
        ctx: &RunCtx<'_>,
        options: &Options,
        filter: Option<&Filter>,
    ) -> Chosen {
        let all = |pattern| {
            Chosen::Some(Self {
                packages: go.packages.clone(),
                pattern,
            })
        };
        match filter {
            None => all(None),
            Some(Filter::Holds(text)) if text.is_empty() => all(None),
            // The text is part of a Go name, so no character of it means anything in a pattern.
            Some(Filter::Holds(text)) if in_a_name(text) => all(Some(text.clone())),
            Some(filter @ Filter::Holds(_)) => Chosen::None(missed(ctx.target, filter)),
            Some(filter @ Filter::Case(id)) => match exact(go, ctx, options, id) {
                Ok(Some(selection)) => Chosen::Some(selection),
                Ok(None) => Chosen::None(missed(ctx.target, filter)),
                Err(why) => Chosen::Unknown(*why),
            },
        }
    }

    /// The same cases of only `packages`.
    pub(super) fn only(&self, packages: &[String]) -> Self {
        Self {
            packages: if packages.iter().any(|package| package == FILES) {
                self.packages.clone()
            } else {
                packages.to_vec()
            },
            pattern: self.pattern.clone(),
        }
    }
}

pub(super) fn missed(target: &str, filter: &Filter) -> Diagnostic {
    Diagnostic::error(
        &code::FILTER_MATCHES_NOTHING,
        format!(
            "target `{target}`: {} `{}` matches none of its cases",
            filter.flag(),
            filter.text()
        ),
    )
}

fn in_a_name(text: &str) -> bool {
    text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The one case `id`, in its own package, or `None` when the target does not hold that package.
fn exact(
    go: &GoTest,
    ctx: &RunCtx<'_>,
    options: &Options,
    id: &CaseId,
) -> fastgate_diag::Result<Option<Selection>> {
    let Some(package) = id.group().filter(|_| in_a_name(id.name())) else {
        return Ok(None);
    };
    Ok(holds(go, ctx, options, package)?.then(|| Selection {
        packages: if package == FILES {
            go.packages.clone()
        } else {
            vec![package.to_owned()]
        },
        pattern: Some(format!("^{}$", id.name())),
    }))
}

/// Whether `package` is one of the target's. Go lists a package it cannot load too, so a broken
/// one beside it does not hide it.
fn holds(
    go: &GoTest,
    ctx: &RunCtx<'_>,
    options: &Options,
    package: &str,
) -> fastgate_diag::Result<bool> {
    let mut held = false;
    let argv: Vec<String> = ["go", "list", "-e"]
        .map(str::to_owned)
        .into_iter()
        .chain(go.packages.iter().cloned())
        .collect();
    let ended = ctx.launcher.run(
        &argv,
        &options.environment(),
        ctx.target_cap(),
        &mut |line| {
            held |= line.trim() == package;
            false
        },
    )?;
    if ended.exit == Some(0) {
        return Ok(held);
    }
    Err(Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "target `{}`: Go could not list its packages (exit {:?})",
            ctx.target, ended.exit
        ),
    )
    .boxed())
}
