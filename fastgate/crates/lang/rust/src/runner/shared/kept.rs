//! A target's `cargo metadata` answer, kept for later runs. A later run takes it while a new call
//! would say the same, proved as the selection's answers are: the same words, folder, wrapper and
//! variables, the same Cargo, and every manifest, config and file that Cargo makes a target of by
//! its place unchanged since before Cargo was asked. Anything unsure asks Cargo again.

use crate::cargo::known::{Question, Workspace};
use crate::metadata::graph;
use fastgate_run::contract::RunCtx;
use fastgate_run::process::{Captured, Ended};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::time::{Duration, Instant};

/// The longest a target waits for Cargo to say which one it is.
const PROBE: Duration = Duration::from_secs(10);

/// What Cargo printed for one metadata call that ended well.
#[derive(Serialize, Deserialize)]
struct Said {
    stdout: String,
    stderr: String,
}

impl Workspace for Said {
    fn workspace(&self) -> Option<Cow<'_, graph::Metadata>> {
        serde_json::from_str(&self.stdout).ok().map(Cow::Owned)
    }
}

/// The question the metadata call `argv` asks for later runs. `None` when a wrapper starts Cargo,
/// because what Cargo sees then is the wrapper's to say, or when Cargo does not say in time which
/// one it is.
pub(super) fn question(ctx: &RunCtx<'_>, argv: &[String], deadline: Instant) -> Option<Question> {
    if !ctx.run.wrap.is_empty() {
        return None;
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let process = super::process_variables(ctx, &[]);
    let key = super::key(
        "later runs",
        (cwd, std::path::Path::new("")),
        argv,
        &ctx.run.wrap,
        &ctx.run.env,
        &process,
    );
    let seen = ctx.launcher.tool_environment(|_| true).into_iter();
    let env = seen.filter_map(|(name, value)| Some((name.into_string().ok()?, value)));
    let limit = deadline
        .checked_duration_since(crate::runner::clock::now())?
        .min(PROBE);
    Question::keyed(key, cwd, env.collect(), limit, |q| ctx.ask_initial(q))
}

/// The answer an earlier run kept for `question`, as Cargo would print it now.
pub(super) fn recalled(question: &Question) -> Option<Captured> {
    let said: Said = question.recall()?;
    Some(Captured {
        stopped: false,
        end: Ended {
            exit: Some(0),
            signal: None,
            killed: false,
            wall: Duration::ZERO,
        },
        stdout: said.stdout.into_bytes(),
        stderr: said.stderr.into_bytes(),
    })
}

/// Keeps `answer`, which Cargo gave after `question` was made, for later runs, when it ended well.
pub(super) fn remember(question: &Question, answer: &Captured) {
    if answer.end.exit != Some(0) || answer.end.killed {
        return;
    }
    let Ok(stdout) = String::from_utf8(answer.stdout.clone()) else {
        return;
    };
    let stderr = String::from_utf8_lossy(&answer.stderr).into_owned();
    question.remember(&Said { stdout, stderr });
}
