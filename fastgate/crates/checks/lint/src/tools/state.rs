//! The state a checker keeps between runs in fastgate's home: mypy's cache folder and Bun's
//! incremental file. Both are kept only from a run fastgate could judge, under a stamp of what the
//! tool leaves out of its own keys.

use super::js::{bun_state, checker};
use super::python::mypy_cache;
use crate::run::{Ctx, Watch, invoke};
use crate::tool::Argv;
use fastgate_base::fs::regular;
use fastgate_diag::findings::result::Status;
use fastgate_workspace::check::{Tool, Unit};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, SystemTime};

/// The state one run holds until its result is judged.
pub(crate) enum State {
    Mypy(mypy_cache::Held),
    Bun(bun_state::State),
    /// tsc's, which goes away with the run.
    Tsc {
        _folder: bun_state::Throwaway,
    },
}

/// Puts the state words in `argv` and holds the state for this run. mypy's is taken only for a
/// unit that asks for it. Bun's is always taken, because every call names its own state file, and a
/// unit that does not ask for state gets an empty one that is deleted after. A program that
/// fastgate never opens keeps none, because nothing says which copy of it left the state.
pub(crate) fn take(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    argv: &mut Argv,
    version: &str,
) -> invoke::Result<Option<State>> {
    Ok(match unit.tool {
        Tool::Mypy if keeps(unit, ctx) => {
            Some(State::Mypy(mypy_cache::take(unit, ctx, watch, argv)?))
        }
        Tool::BunCheck => Some(State::Bun(bun_state::take(
            unit, ctx, watch, argv, version,
        )?)),
        Tool::Tsc if composite(unit, ctx) => {
            let state = bun_state::for_composite(argv).map_err(|why| {
                let why = format!("could not prepare the state file of tsc: {why}");
                invoke::unreadable(unit, &why)
            })?;
            Some(State::Tsc { _folder: state })
        }
        _ => None,
    })
}

/// Whether other projects can refer to this one of TypeScript.
fn composite(unit: &Unit, ctx: &Ctx<'_>) -> bool {
    let setup = checker::setup(unit, &unit.cwd(ctx.root));
    setup.is_ok_and(|setup| setup.composite == Some(true))
}

/// Whether `unit` keeps state between its runs.
pub(crate) fn keeps(unit: &Unit, ctx: &Ctx<'_>) -> bool {
    let unseen = ctx
        .control
        .bound
        .is_some_and(|bound| bound.search.is_some());
    unit.incremental && !unseen
}

impl State {
    /// Keeps what a judged run left for the next one, or clears what it may not leave.
    pub(crate) fn settle(
        self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        status: Status,
        read: &BTreeSet<String>,
    ) {
        match self {
            Self::Mypy((cache, _own)) if status != Status::NotRun => cache.keep(read),
            Self::Mypy(_) | Self::Tsc { .. } => {}
            Self::Bun(state) => state.settle(unit, ctx, status, read),
        }
    }
}

/// A digest of the unit, of `extra`, and of the text of each config the tool can read, because a
/// tool can leave options out of its own keys.
pub(crate) fn stamp(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    extra: &str,
) -> invoke::Result<String> {
    let mut all = Sha256::new();
    all.update(format!("{unit:?}\0{extra}"));
    for config in &watch.configs {
        let text = regular::read(&ctx.root.join(config), crate::tools::chains::MAX_CONFIG)
            .map_err(|_| invoke::unreadable(unit, &format!("could not read `{config}`")))?;
        all.update(format!("\0{config}\0{:?}\0", text.as_ref().map(Vec::len)));
        all.update(text.unwrap_or_default());
    }
    Ok(fastgate_base::hex::encode(all.finalize()))
}

/// Whether every file in `read` is older than the current second. A tool that takes a file for
/// unchanged while its size and the whole second of its time are would miss an edit made within
/// that second.
pub(crate) fn settled(read: &BTreeSet<String>) -> bool {
    let second = |time: SystemTime| {
        let since = time.duration_since(SystemTime::UNIX_EPOCH);
        since.map_or(0, |since| since.as_secs())
    };
    // A file's time comes from a clock that can be some milliseconds behind.
    let now = second(SystemTime::now() - Duration::from_millis(20));
    let settled = |path: &String| {
        let time = fs::metadata(path).and_then(|meta| meta.modified());
        time.is_ok_and(|time| second(time) < now)
    };
    read.iter().all(settled)
}

/// Deletes the state `unit` keeps, as a failed check with none does, so its next check with state
/// starts empty. It waits for a run that holds that state.
pub fn forget(unit: &Unit, ctx: &Ctx<'_>) {
    if unit.tool == Tool::BunCheck {
        bun_state::forget(unit, ctx);
    }
}
