//! Remove inherited session state and normalize the locale before admission or execution.

use crate::frame::spec::Failure;
use fastgate_base::env::display_term;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::CANNOT_START;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::load::{Enter, Named};
use fastgate_workspace::config::{Config, session_environment};
use fastgate_workspace::git::{Repo, in_a_checkout};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

/// As [`load`], for a process that will look at the whole checkout. Git lists it while the rest of
/// the config is loaded, because in a large checkout the list takes longer than that.
pub(crate) fn load_and_list(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    let whole = |root: &Path, config: &Config| {
        enter(root, config).map_err(|e| e.0)?;
        if in_a_checkout(root)
            && let Ok(repo) = Repo::open_kept(root)
        {
            repo.list_ahead();
        }
        Ok(())
    };
    load_with(args, whole)
}

pub(crate) fn load(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    load_with(args, |root, config| enter(root, config).map_err(|e| e.0))
}

fn load_with(
    args: &clap::ArgMatches,
    whole: fn(&Path, &Config) -> Result<(), Vec<Diagnostic>>,
) -> Result<Loaded, Failure> {
    let early = enter_early;
    let loaded = crate::selection::load_entering(args, Enter { early, whole })?;
    // Latch fastgate's own terminal display hints once after any self-restart.
    let _ = display_term();
    Ok(loaded)
}

/// Restarts this process when its environment is not the one the project's commands get: without
/// the session's variables, in one locale, and with the Rust that the project pins.
pub(in crate::commands) fn enter(root: &Path, config: &Config) -> Result<(), Failure> {
    // Plan and why can enter with an already loaded config. Filter before asking for Rust.
    let change =
        || session_environment::Filtered::of(&config.all_pass_env(), &config.strip_session_env);
    if let Some(path) = shortened(&config.remove_path)? {
        return restart(&change(), &BTreeMap::new(), Some(path));
    }
    let pinned =
        crate::frame::handed::pinned_rust(|| fastgate_lang_rust::pinned::settle(root, config));
    let mut rust = pinned.map_or_else(Default::default, |pinned| pinned.variables.clone());
    rust.retain(|name, value| std::env::var_os(name) != wanted(value));
    restart(&change(), &rust, None)
}

/// The same without the pinned Rust, which only the whole config tells. A shell that names a Rust of
/// its own waits for it, because two restarts would cost more than this one saves.
fn enter_early(root: &Path, named: &Named) -> Result<(), Vec<Diagnostic>> {
    let path = shortened(&named.remove_path).map_err(|e| e.0)?;
    if path.is_none() && fastgate_lang_rust::pinned::may_replace(root) {
        return Ok(());
    }
    restart(
        &session_environment::Filtered::of(&named.keep, &named.remove),
        &BTreeMap::new(),
        path,
    )
    .map_err(|e| e.0)
}

/// Only the inherited path changes. An explicit setting of a command still wins.
fn shortened(remove: &[String]) -> Result<Option<OsString>, Failure> {
    if remove.is_empty() {
        return Ok(None);
    }
    let Some(search) = std::env::var_os("PATH") else {
        return Ok(None);
    };
    let entries = || std::env::split_paths(&search);
    let omit = |entry: &std::path::PathBuf| session_environment::removes_folder(entry, remove);
    if !entries().any(|entry| omit(&entry)) {
        return Ok(None);
    }
    let fail = |why| Diagnostic::error(&CANNOT_START, why);
    let mut kept = entries().filter(|entry| !omit(entry)).peekable();
    if kept.peek().is_none() {
        return Err(fail("checks.path.remove would leave no folder on PATH").into());
    }
    let path = std::env::join_paths(kept)
        .map_err(|_| fail("cannot represent PATH after checks.path.remove"))?;
    Ok(Some(path))
}

/// An empty value stands for a variable that is not set.
fn wanted(value: &str) -> Option<OsString> {
    (!value.is_empty()).then(|| value.into())
}

/// Restarts the same executable with the same PID, arguments and descriptors, when something
/// changes. This runs before admission so tool probes, recipes and runners share the same
/// environment.
fn restart(
    change: &session_environment::Filtered,
    rust: &BTreeMap<String, String>,
    path: Option<OsString>,
) -> Result<(), Failure> {
    if change.gone.is_empty() && change.locale.is_none() && rust.is_empty() && path.is_none() {
        return Ok(());
    }
    let term = std::env::var("TERM").ok();
    let colorterm = std::env::var("COLORTERM").ok();
    let display_args =
        crate::frame::handed::display_handoff_args(term.as_deref(), colorterm.as_deref());
    let trace_seed =
        fastgate_base::trace::handoff_re_exec().and_then(|seed| serde_json::to_string(&seed).ok());
    let trace_seed = trace_seed.iter();
    let why = fastgate_base::launch::replace_current(|command| {
        // The display hint stands before the arguments that the restarted process replays.
        command
            .args(display_args)
            .args(crate::frame::handed::starter_handoff_args())
            .args(crate::frame::handed::rust_handoff_args())
            .args(trace_seed.flat_map(|seed| [fastgate_base::trace::ARG_MARKER, seed.as_str()]))
            .args(crate::frame::strip_trace_args(
                crate::frame::handed::replay_args(),
            ));
        if let Some(search) = path {
            command.env("PATH", search);
        }
        for name in &change.gone {
            command.env_remove(name);
        }
        for (name, value) in rust {
            match wanted(value) {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        if let Some(want) = change.locale {
            command.env("LC_ALL", want);
        }
    });
    let why = format!("could not start with the test environment ({why})");
    Err(Diagnostic::error(&CANNOT_START, why).into())
}
