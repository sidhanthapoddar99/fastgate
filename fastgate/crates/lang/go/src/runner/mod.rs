//! Runs a target with one `go test`, which builds each test program once, starts the first while
//! others still build, and answers an unchanged package from its saved results. What Go cannot
//! vouch for runs again in a second `go test` after it.

mod command;
pub(crate) mod protocol;
mod report;
mod results;
mod saved;
mod selection;

use crate::{
    Folder, cache::Source, cache::headers, listed, listed::package::Package, trust::Trust,
};
use command::Options;
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, Listing, ResultSink, RunCtx, Runner,
};
use fastgate_run::language::ToolQuery;
use fastgate_run::process::Ended;
use fastgate_run::session::Phase;
use fastgate_workspace::config::{GoTest, RunKind};
use results::Results;
use selection::{Chosen, Selection};
use std::path::PathBuf;
use std::time::Duration;

pub(crate) struct GoRunner<'a> {
    go: &'a GoTest,
    shared_cache: Folder<'a>,
    /// Whether the run reuses nothing.
    fresh: bool,
    /// Whether the run is over a change that holds Go source alone.
    only_source: bool,
}

/// Every process of the target that ended, as one end.
struct Ran {
    end: Ended,
    /// Packages that had to run again, which need an end of their own.
    again: Vec<String>,
}

impl<'a> GoRunner<'a> {
    pub(crate) fn of(
        kind: &'a RunKind,
        shared_cache: Folder<'a>,
        (fresh, only_source): (bool, bool),
    ) -> Option<Self> {
        if let RunKind::Go(go) = kind {
            return Some(Self {
                go,
                shared_cache,
                fresh,
                only_source,
            });
        }
        None
    }
}

impl Runner for GoRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::TopLevel,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let mut options = Options::of(self.go, ctx);
        let selection = match Selection::of(self.go, ctx, &options, filter) {
            Chosen::Some(selection) => selection,
            Chosen::None(why) => return Executed::new(Listing::Missed(why), None, Vec::new()),
            Chosen::Unknown(why) => return Executed::stopped(why),
        };
        if self.fresh {
            match self.has_unkeyed(ctx, &options) {
                Ok(found) => options.rebuild = found,
                Err(d) => return Executed::stopped(*d),
            }
        }
        let mut results = Results::default();
        let ran = {
            let _run = fastgate_base::trace::target_span("go_test", ctx.target);
            match self.trust(ctx, filter, &options, &selection) {
                Some(trust) => {
                    let trust = (trust, self.only_source);
                    saved::run(ctx, &options, &selection, trust, (&mut results, sink))
                }
                None => {
                    let argv = options.test(&selection, None);
                    go_test(ctx, &options, &argv, ctx.target_cap(), &mut results, sink).map(|end| {
                        Ran {
                            end,
                            again: Vec::new(),
                        }
                    })
                }
            }
        };
        results.stop(sink);
        report::executed(ctx, filter, &options, results, ran)
    }
}

impl GoRunner<'_> {
    /// What Go's saved results need to answer for this run, or `None` when the run must not ask
    /// for them: it reuses nothing, it runs one case to see it run, or something Go does not key
    /// stands between it and the tests. A run that may not take a tool's saved answer, because a
    /// file Git never lists moved since the target's pass, leaves every result saved before alone.
    fn trust(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        options: &Options,
        selection: &Selection,
    ) -> Option<Trust> {
        let one_case = matches!(filter, Some(Filter::Case(_)));
        if self.fresh || one_case || !ctx.run.wrap.is_empty() || options.unkeyed_flag() {
            return None;
        }
        let packages = &selection.packages;
        self.cache(ctx)
            .and_then(|cache| Trust::start(&cache, ctx.root, packages, !ctx.replay))
            .map_err(|why| {
                ctx.launcher
                    .note(&format!("every package runs, because {why}"));
            })
            .ok()
    }

    fn cache(&self, ctx: &RunCtx<'_>) -> Result<PathBuf, String> {
        match Source::disk_path(ctx.root, &ctx.run.env) {
            Some(path) => Ok(path),
            None => (self.shared_cache)().map_err(|fault| fault.cause),
        }
    }

    /// Whether the target builds a package that Go does not key by all it is built from. A target
    /// whose packages Go cannot list may build one too.
    fn has_unkeyed(&self, ctx: &RunCtx<'_>, options: &Options) -> fastgate_diag::Result<bool> {
        if let Some(printed) = cached_list(ctx, &self.go.packages, listed::ALL)
            .or_else(|| cached_list(ctx, &self.go.packages, listed::FILES))
            && let Ok(packages) = Package::read(&printed)
        {
            return Ok(packages.iter().any(Package::has_unkeyed_headers));
        }
        let mut found = false;
        let ended = list(ctx, options, &self.go.packages, headers::UNKEYED, |line| {
            found |= !line.trim().is_empty();
        })?;
        Ok(found || ended.exit != Some(0))
    }
}

/// Variables `Go::prepare_env` fills in when absent or empty; they do not affect `go list`.
const PREPARE_ENV: &[&str] = &["GOCACHE", "GOTMPDIR"];

/// Reads a matching pre-run `go list` answer from the target's lookup phase without spawning Go.
pub(super) fn cached_list(
    ctx: &RunCtx<'_>,
    packages: &[String],
    format: &'static [&'static str],
) -> Option<String> {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let query = ToolQuery::new("go", listed::args(packages, format), cwd);
    ctx.cached_initial(&query, PREPARE_ENV)
}

/// A fresh build only needs to see whether any header is unkeyed. A run taking saved results
/// needs the import graph instead. Each asks once, under the same guard and variables as `go test`.
fn list(
    ctx: &RunCtx<'_>,
    options: &Options,
    packages: &[String],
    format: &'static [&'static str],
    mut observe: impl FnMut(&str),
) -> fastgate_diag::Result<Ended> {
    let _list = fastgate_base::trace::agg_target_span("test_list", ctx.target);
    let argv: Vec<_> = std::iter::once("go")
        .chain(listed::args(packages, format))
        .map(str::to_owned)
        .collect();
    ctx.launcher.run(
        &argv,
        &options.environment(),
        ctx.target_cap(),
        &mut |line| {
            observe(line);
            false
        },
    )
}

fn go_test(
    ctx: &RunCtx<'_>,
    options: &Options,
    argv: &[String],
    cap: Option<Duration>,
    results: &mut Results,
    sink: &mut dyn ResultSink,
) -> fastgate_diag::Result<Ended> {
    ctx.launcher
        .run(argv, &options.environment(), cap, &mut |line| {
            results.line(line, sink, &|text| ctx.launcher.redact(text))
        })
}
