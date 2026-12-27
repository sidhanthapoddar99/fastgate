//! Two disjoint sets of packages sharing the target's grant, deadline, guard and report.

use super::{Results, command::Options, selection::Selection};
use crate::{goflags, settings::Settings, trust::Trust, wide::Wide};
use fastgate_run::contract::{ResultSink, RunCtx, ToolReplay};
use fastgate_run::language::ToolQuery;
use fastgate_run::process::Ended;
use std::sync::mpsc;
use std::time::Instant;

type Lines = mpsc::SyncSender<(bool, String)>;

/// Leave a cold build to a single Go process. Keep flags such as -p, -failfast, -exec and
/// coverage on the original invocation. Empty GOFLAGS can still mean flags from Go's settings.
pub(super) fn candidate(ctx: &RunCtx<'_>, options: &Options, selection: &Selection) -> bool {
    if options.width < 2
        || ctx.case_order.is_empty()
        || ctx.replay != ToolReplay::Allow
        || selection.pattern.is_some()
    {
        return false;
    }
    let plain = |flags: &[u8]| {
        goflags::flags(flags).all(|flag| {
            matches!(
                flag,
                Some((b"race" | b"tags" | b"trimpath" | b"short" | b"mod", _))
            )
        })
    };
    if !options.goflags.is_empty() || ctx.run.env.get("GOENV").is_some_and(|v| v == "off") {
        return plain(&options.goflags);
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let query = ToolQuery::new("go", ["env", "-json"], cwd);
    ctx.ask_initial(&query)
        .and_then(|printed| Settings::read(&printed).ok())
        .is_some_and(|settings| plain(settings.get("GOFLAGS").as_bytes()))
}

pub(super) struct Pair {
    normal: Vec<String>,
    fresh: Vec<String>,
}

impl Pair {
    /// Only ordinary import paths can stand in place of the package patterns. Bound the expanded
    /// command even where the system has a short command line limit.
    pub(super) fn plan(wide: &Wide) -> Option<Self> {
        let mut bytes = 0;
        for path in &wide.selected {
            bytes += path.len() + 1;
            if bytes > 24 * 1024
                || path.starts_with(['-', '.', '/'])
                || path.ends_with(".go")
                || path.contains("...")
                || matches!(
                    path.as_str(),
                    "" | "command-line-arguments" | "all" | "cmd" | "std"
                )
            {
                return None;
            }
        }
        let (fresh, normal): (Vec<_>, Vec<_>) = wide
            .selected
            .iter()
            .cloned()
            .partition(|path| wide.why(path).is_some());
        (!fresh.is_empty() && !normal.is_empty()).then_some(Self { normal, fresh })
    }

    /// Each Go command defaults -p to its GOMAXPROCS. Their sum stays within the one suite's
    /// grant. The consumer alone drives the case sink, in arrival order within each stream.
    pub(super) fn run(
        self,
        ctx: &RunCtx<'_>,
        options: &Options,
        trust: &Trust,
        started: Instant,
        (results, sink): (&mut Results, &mut dyn ResultSink),
    ) -> fastgate_diag::Result<Ended> {
        ctx.launcher.note(&format!(
            "fastgate: {} packages run fresh beside {} whose saved results Go can check",
            self.fresh.len(),
            self.normal.len()
        ));
        let (send, receive) = mpsc::sync_channel(2);
        let launch =
            |packages, width, saved, tx| launch(ctx, options, started, packages, width, saved, tx);
        let width = options.width / 2;
        let began = Instant::now();
        let (one, two) = std::thread::scope(|scope| {
            let tx = send.clone();
            let one = scope.spawn(move || launch(self.normal, width, Some(trust), tx));
            let two = scope.spawn(move || launch(self.fresh, options.width - width, None, send));
            for (saved, line) in receive {
                let n = results.savings.len();
                results.line(&line, sink, &|text| ctx.launcher.redact(text));
                if !saved {
                    results.savings.truncate(n);
                }
            }
            (one.join(), two.join())
        });
        let failed = |_| ctx.cannot_start("a Go test command did not finish");
        let (one, two) = (one.map_err(failed)??, two.map_err(failed)??);
        Ok(Ended {
            wall: began.elapsed(),
            killed: one.killed || two.killed,
            signal: one.signal.or(two.signal),
            exit: one.exit.zip(two.exit).map(|(a, b)| a.max(b)),
        })
    }
}

fn launch(
    ctx: &RunCtx<'_>,
    options: &Options,
    started: Instant,
    packages: Vec<String>,
    width: u32,
    saved: Option<&Trust>,
    tx: Lines,
) -> fastgate_diag::Result<Ended> {
    let selection = Selection {
        packages,
        pattern: None,
    };
    let argv = options.test(&selection, saved);
    let env = [("GOMAXPROCS".into(), width.to_string())];
    let cap = ctx.target_cap().saturating_sub(started.elapsed());
    ctx.launcher.run(&argv, &env, cap, &mut |line| {
        tx.send((saved.is_some(), line.to_owned())).is_ok()
    })
}
