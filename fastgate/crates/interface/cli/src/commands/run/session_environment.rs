//! Remove inherited session state and normalize the locale before admission or execution.

use crate::frame::spec::Failure;
use fastgate_base::env::{RETIRED_SEED_ENV, display_term, fixed_locale, fold_name, is_locale_name};
use fastgate_diag::codes::run::CANNOT_START;
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::{Config, session_environment};
use fastgate_workspace::git::{Repo, in_a_checkout};
use std::ffi::OsStr;
use std::path::Path;

/// As [`load`], for a process that will look at the whole checkout. Git lists it while the rest of
/// the config is loaded, because in a large checkout the list takes longer than that.
pub(crate) fn load_and_list(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    load_with(args, |root, config| {
        enter(root, config).map_err(|e| e.0)?;
        if in_a_checkout(root)
            && let Ok(repo) = Repo::open_kept(root)
        {
            repo.list_ahead();
        }
        Ok(())
    })
}

pub(crate) fn load(args: &clap::ArgMatches) -> Result<Loaded, Failure> {
    load_with(args, |root, config| enter(root, config).map_err(|e| e.0))
}

fn load_with(
    args: &clap::ArgMatches,
    enter: fn(&Path, &Config) -> Result<(), Vec<Diagnostic>>,
) -> Result<Loaded, Failure> {
    let loaded = crate::selection::load_entering(args, enter)?;
    if std::env::var_os(RETIRED_SEED_ENV).is_some() {
        return Err(Diagnostic::error(
            &BAD_VALUE,
            format!("{RETIRED_SEED_ENV} has been removed with cross-worktree Cargo dependency seeding. Unset it before running fastgate."),
        ).into());
    }
    // Latch fastgate's own terminal display hints once after any self-restart.
    let _ = display_term();
    Ok(loaded)
}

/// Restarts this process when its environment is not the one the project's commands get: without
/// the session's variables, in one locale, and with the Rust that the project pins.
pub(in crate::commands) fn enter(root: &Path, config: &Config) -> Result<(), Failure> {
    let locale = fixed_locale();
    let passed = |name: &str| {
        let folded = fold_name(name.to_owned());
        config
            .pass_env
            .iter()
            .any(|item| fold_name(item.clone()) == folded)
    };
    let pass_other_locale = config.pass_env.iter().any(|name| {
        let folded = fold_name(name.clone());
        is_locale_name(&folded) && folded != "LC_ALL"
    });
    let pass_lc_all = passed("LC_ALL");
    let names: Vec<_> = std::env::vars_os()
        .filter(|(name, value)| {
            let (extra, pass) = (&config.strip_session_env, &config.pass_env);
            session_environment::strips(name, value, extra, pass)
                || (locale.is_some()
                    && name.to_str().is_some_and(|n| {
                        let folded = fold_name(n.to_owned());
                        is_locale_name(&folded)
                            && !passed(n)
                            && (folded != "LC_ALL" || pass_other_locale)
                    }))
        })
        .map(|(name, _)| name)
        .collect();
    let set_locale = locale
        .filter(|_| !pass_lc_all && !pass_other_locale)
        .filter(|want| std::env::var_os("LC_ALL").as_deref() != Some(OsStr::new(*want)));
    let pinned =
        crate::commands::gate::pinned_rust(|| fastgate_lang_rust::pinned::settle(root, config));
    let mut rust = pinned.map_or_else(Default::default, |pinned| pinned.variables.clone());
    let wanted = |value: &str| (!value.is_empty()).then(|| OsStr::new(value).to_owned());
    rust.retain(|name, value| std::env::var_os(name) != wanted(value));
    if names.is_empty() && set_locale.is_none() && rust.is_empty() {
        return Ok(());
    }
    let term = std::env::var("TERM").ok();
    let colorterm = std::env::var("COLORTERM").ok();
    let display_args =
        crate::commands::gate::display_handoff_args(term.as_deref(), colorterm.as_deref());
    let trace_seed =
        fastgate_base::trace::handoff_re_exec().and_then(|seed| serde_json::to_string(&seed).ok());
    // Restart the same executable with the same PID, arguments and descriptors. This runs before
    // admission so tool probes, prepare steps and runners share the same environment.
    let why = fastgate_base::launch::replace_current(|command| {
        // Pass the resolved worktree and display hint before the arguments the gate will replay.
        command
            .args(crate::commands::gate::handoff_args())
            .args(display_args)
            .args(crate::commands::gate::starter_handoff_args())
            .args(crate::commands::gate::rust_handoff_args())
            .args(
                trace_seed
                    .iter()
                    .flat_map(|seed| [fastgate_base::trace::ARG_MARKER, seed.as_str()]),
            )
            .args(crate::frame::strip_trace_args(
                crate::commands::gate::replay_args(),
            ));
        for name in names {
            command.env_remove(name);
        }
        for (name, value) in &rust {
            match wanted(value) {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        if let Some(want) = set_locale {
            command.env("LC_ALL", want);
        }
    });
    Err(Diagnostic::error(
        &CANNOT_START,
        format!("could not start with the test environment ({why})"),
    )
    .into())
}
