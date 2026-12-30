//! Which packages and which top-level cases a run asks Go for.

use super::command::Options;
use fastgate_diag::Diagnostic;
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
            Some(Filter::Holds(texts)) if texts.iter().any(String::is_empty) => all(None),
            // A text that is part of a Go name has no character that means anything in a
            // pattern. Any other text is in no Go name, so it takes no case.
            Some(filter @ Filter::Holds(texts)) => {
                let named = texts.iter().map(String::as_str).filter(|t| in_a_name(t));
                let named: Vec<&str> = named.collect();
                if named.is_empty() {
                    Chosen::None(filter.missed(ctx.target))
                } else {
                    all(Some(named.join("|")))
                }
            }
            Some(filter @ Filter::Files(_)) => Chosen::None(filter.missed(ctx.target)),
            Some(filter @ Filter::Case(id)) => match exact(go, ctx, options, id) {
                Ok(Some(selection)) => Chosen::Some(selection),
                Ok(None) => Chosen::None(filter.missed(ctx.target)),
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
    let why = format!("Go could not list its packages (exit {:?})", ended.exit);
    Err(ctx.cannot_start(&why).boxed())
}
