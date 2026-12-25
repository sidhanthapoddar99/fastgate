//! The arguments every command that loads the config takes, and the load options they give with
//! the process's environment, so a flag means the same thing in every command.

use crate::frame::spec::{EnvVar, Failure};
use clap::{Arg, ArgAction, ArgMatches};
use fastgate_base::env::CONFIG_ENV;
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{CONFIG_DIR, FlagValue, LoadOptions, OPTIONS, OptionDef};
use std::{ffi::OsString, path::PathBuf};

pub(crate) const HOME_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::HOME_ENV,
    meaning: "the home folder, which holds this computer's fastgate.yaml",
    default: Some(fastgate_store::DEFAULT_TEXT),
};

pub(crate) const CONFIG_VAR: EnvVar = EnvVar {
    name: CONFIG_ENV,
    meaning: "the project file to read, as --config does",
    default: None,
};

pub(crate) const CONFIG_DIR_VAR: EnvVar = EnvVar {
    name: CONFIG_DIR.env,
    meaning: "the folder holding the machine settings, as --config-dir does",
    default: None,
};

pub(crate) const CASE_LIMIT_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::CASE_LIMIT_ENV,
    meaning: "checks.case-limit over every config file, as --case-limit does",
    default: None,
};

pub(crate) const LIMIT_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::LIMIT_ENV,
    meaning: "checks.limit over every config file, as --limit does",
    default: None,
};

/// The variables every command that loads the config names in its help: the home,
/// `FASTGATE_CONFIG`, and one per option. A test checks this list against the config crate's own.
pub(crate) const CONFIG_VARS: &[EnvVar] = &[
    HOME_VAR,
    CONFIG_VAR,
    CONFIG_DIR_VAR,
    CASE_LIMIT_VAR,
    LIMIT_VAR,
];

/// Only a config in the old form has a place for it, so no help names it. With any other config it
/// is a usage error that says what to do instead.
const TIER: &str = "general.tier";

/// The load arguments given on the command line, as they were given, so a command printed for the
/// user to run next reads the same config.
pub(crate) fn given(m: &ArgMatches) -> Vec<OsString> {
    // A command without one of these arguments, such as `check` without `--set`, typed none of it.
    let typed = |id: &str| {
        m.ids().any(|known| known.as_str() == id)
            && m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    };
    let mut out = Vec::new();
    if typed("config")
        && let Some(p) = m.get_one::<PathBuf>("config")
    {
        out.extend(["--config".into(), p.as_os_str().to_owned()]);
    }
    let mut ordered: Vec<(usize, OsString, OsString)> = Vec::new();
    for opt in OPTIONS {
        if typed(opt.key)
            && let Some(v) = m.get_one::<String>(opt.key)
        {
            let pos = m.index_of(opt.key).unwrap_or(0);
            ordered.push((pos, opt.flag.into(), v.into()));
        }
    }
    if typed("set")
        && let (Some(indices), Some(values)) = (m.indices_of("set"), m.get_many::<String>("set"))
    {
        for (pos, v) in indices.zip(values) {
            ordered.push((pos, "--set".into(), v.into()));
        }
    }
    ordered.sort_by_key(|(pos, _, _)| *pos);
    for (_, flag, val) in ordered {
        out.extend([flag, val]);
    }
    out
}

/// `--config` and one flag per option a flag can set. Every command that loads the config takes
/// these, so a flag means the same thing everywhere.
pub(crate) fn load_args() -> Vec<Arg> {
    let mut args = vec![config_file_arg()];
    for opt in OPTIONS.iter().filter(|o| o.key != CONFIG_DIR.key) {
        let name = opt.flag.trim_start_matches("--");
        let arg = Arg::new(opt.key)
            .long(name)
            .value_name("VALUE")
            .hide(opt.key == TIER)
            .help(format!(
                "Sets `{}` over every config file [default: from the config files]",
                opt.key
            ));
        let old = opt.old_flag.map(|old| old.trim_start_matches("--"));
        args.push(arg.aliases(old));
    }
    args
}

/// Repeatable `--set <key>=<value>` override in the flags layer, attached to `run`, `gate`,
/// `lint`, `typecheck`, `plan`, `config show` and `config explain`.
pub(crate) fn set_arg() -> Arg {
    Arg::new("set")
        .long("set")
        .action(ArgAction::Append)
        .value_name("KEY=VALUE")
        .help("Overrides one config key in the flags layer (repeatable; later wins)")
}

pub(crate) fn config_file_arg() -> Arg {
    Arg::new("config")
            .long("config")
            .value_name("PATH")
            .value_parser(clap::value_parser!(PathBuf))
            .help("The project file to read [default: the first .fastgate/fastgate.yaml in this folder or above, up to the checkout root]")
}

pub(crate) fn config_dir_arg() -> Arg {
    Arg::new(CONFIG_DIR.key)
        .long("config-dir")
        .global(true)
        .value_name("DIR")
        .help("Read this computer's settings from DIR [default: the fastgate home]")
}

/// Every `FASTGATE_*` variable that something reads, so any other one gets a warning. No help names
/// the older names of an option, nor the one that only the live view sets, for the view it starts
/// in its stead.
fn known_vars() -> Vec<&'static str> {
    super::ALL
        .iter()
        .flat_map(|spec| spec.env.iter().map(|e| e.name))
        .chain(OPTIONS.iter().flat_map(OptionDef::vars))
        .chain([fastgate_base::env::VIEW_ENV])
        .collect()
}

/// The load options these arguments, the process's environment and fastgate's home give, and
/// the warnings reading the environment raised.
pub(crate) fn load_options(m: &ArgMatches) -> Result<(LoadOptions, Vec<Diagnostic>), Failure> {
    let mut ordered: Vec<(usize, FlagValue)> = Vec::new();
    for opt in OPTIONS {
        if let Some(v) = m.try_get_one::<String>(opt.key).ok().flatten() {
            let pos = m.index_of(opt.key).unwrap_or(0);
            ordered.push((pos, FlagValue::option(opt.key, v.clone())));
        }
    }
    if let Ok(Some(values)) = m.try_get_many::<String>("set")
        && let Some(indices) = m.indices_of("set")
    {
        for (pos, v) in indices.zip(values) {
            ordered.push((pos, FlagValue::set(v.clone())));
        }
    }
    ordered.sort_by_key(|(pos, _)| *pos);
    let flags = ordered.into_iter().map(|(_, flag)| flag).collect();
    options_from(m.get_one::<PathBuf>("config").cloned(), flags)
}

/// The load options of the current folder and the process's environment alone, for a command
/// that takes no load flags, such as the live view.
pub(crate) fn process_options() -> Result<(LoadOptions, Vec<Diagnostic>), Failure> {
    options_from(None, Vec::new())
}

fn options_from(
    config: Option<PathBuf>,
    flags: Vec<FlagValue>,
) -> Result<(LoadOptions, Vec<Diagnostic>), Failure> {
    let home = fastgate_store::locate()?.path;
    let cwd = std::env::current_dir().map_err(|e| {
        Failure(vec![Diagnostic::error(
            &codes::cli::INTERNAL,
            format!("the current folder could not be read: {e}"),
        )])
    })?;
    let (mut options, warnings) =
        LoadOptions::from_process(cwd, config, Some(home), flags, &known_vars())?;
    options.running_version = crate::version::read().map(str::to_owned);
    Ok((options, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The older names go on working, but no help names them: one word for one thing.
    #[test]
    fn the_help_names_the_variables_that_the_config_reads() {
        let named: Vec<_> = CONFIG_VARS.iter().map(|e| e.name).collect();
        let hidden: Vec<_> = OPTIONS
            .iter()
            .filter_map(|option| option.old_env)
            .chain([fastgate_base::env::TIER_ENV])
            .collect();
        for name in fastgate_workspace::config::env_vars() {
            assert!(
                named.contains(&name) != hidden.contains(&name),
                "{name} is read, and the help either names it or hides it"
            );
            assert!(known_vars().contains(&name), "{name}");
        }
    }

    /// `--budget` and `--timeout` stand in the scripts of projects.
    #[test]
    fn the_older_flags_set_the_same_options() {
        let command = clap::Command::new("x").args(load_args());
        let given = command
            .try_get_matches_from(["x", "--budget", "5s", "--timeout", "9m"])
            .unwrap();
        assert_eq!(
            super::given(&given),
            ["--case-limit", "5s", "--limit", "9m"].map(OsString::from)
        );
    }
}
