//! The arguments every command that loads the config takes, and the load options they give with
//! the process's environment, so a flag means the same thing in every command.

use clap::{Arg, ArgMatches};
use fast_gate_config::{FlagValue, LoadOptions, OPTIONS};
use fast_gate_diag::{Diagnostic, codes};
use std::path::PathBuf;

/// `--config` and one flag per option a flag can set. Every command that loads the config takes
/// these, so a flag means the same thing everywhere.
pub fn load_args() -> Vec<Arg> {
    let mut args = vec![
        Arg::new("config")
            .long("config")
            .value_name("PATH")
            .value_parser(clap::value_parser!(PathBuf))
            .help("The project file to read [env: FASTGATE_CONFIG] [default: the first fast-gate.toml in this folder or above]"),
    ];
    for opt in OPTIONS {
        let name = opt.flag.trim_start_matches("--");
        args.push(
            Arg::new(opt.key)
                .long(name)
                .value_name("VALUE")
                .help(format!(
                    "Sets `{}` over every config file [env: {}] [default: from the config files]",
                    opt.key, opt.env
                )),
        );
    }
    args
}

/// The `FASTGATE_*` variables the program reads outside the config crate. The frame replaces
/// this with the union of every command's declared variables.
const OTHER_VARS: &[&str] = &["FASTGATE_HOME"];

/// The load options these arguments, the process's environment and fast-gate's home give, and
/// the warnings reading the environment raised. A failure is a list, as a failed load is.
pub fn load_options(
    m: &ArgMatches,
    home: Option<PathBuf>,
) -> Result<(LoadOptions, Vec<Diagnostic>), Vec<Diagnostic>> {
    let cwd = std::env::current_dir().map_err(|e| {
        vec![Diagnostic::error(
            &codes::cli::INTERNAL,
            format!("the current folder could not be read: {e}"),
        )]
    })?;
    let flags = OPTIONS
        .iter()
        .filter_map(|opt| {
            m.get_one::<String>(opt.key).map(|v| FlagValue {
                key: opt.key.to_owned(),
                value: v.clone(),
            })
        })
        .collect();
    LoadOptions::from_process(
        cwd,
        m.get_one::<PathBuf>("config").cloned(),
        home,
        flags,
        OTHER_VARS,
    )
}
