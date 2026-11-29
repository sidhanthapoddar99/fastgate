//! The frame every command runs in: it parses the command line, runs the command, prints its
//! outcome as text or one JSON document, maps it to the exit code, and catches panics.

pub mod catalog;
pub mod emit;
pub mod exits;
mod panic;
pub mod spec;
pub mod tree;
pub mod usage_error;

use clap::ArgMatches;
use clap::error::ErrorKind;
use emit::Printed;
use spec::{Ctx, Failure, Outcome};
use std::ffi::OsString;

/// Runs fast-gate with this process's arguments and returns its exit code.
pub fn main() -> std::process::ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let json = wants_json(&args);
    panic::install();
    let printed = std::panic::catch_unwind(|| invoke(&args, json))
        .unwrap_or_else(|_| emit::failed(json, "", &[panic::diagnostic()], exits::PANIC_EXIT));
    std::process::ExitCode::from(emit::write(&printed))
}

/// `--json` anywhere before `--`. Read from the raw arguments, so a command line the parser refuses
/// still gets its error as a JSON document.
fn wants_json(args: &[OsString]) -> bool {
    args.iter()
        .skip(1)
        .take_while(|a| *a != "--")
        .any(|a| a == "--json")
}

fn invoke(args: &[OsString], json: bool) -> Printed {
    #[cfg(debug_assertions)]
    if std::env::var_os("FASTGATE_TEST_PANIC").is_some() {
        panic!("FASTGATE_TEST_PANIC is set");
    }
    let root = tree::tree();
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let path = tree::path_in_args(&root, &words);
    match root.clone().try_get_matches_from(args) {
        Ok(m) => dispatch(&root, &m, json),
        Err(e) => parse_error(&root, &e, &path, &words, json),
    }
}

fn dispatch(root: &clap::Command, m: &ArgMatches, json: bool) -> Printed {
    let Some((name, sub)) = m.subcommand() else {
        return bare(root, json);
    };
    let Some(spec) = crate::commands::ALL.iter().find(|s| s.name == name) else {
        let d = fast_gate_diag::Diagnostic::error(
            &fast_gate_diag::codes::cli::INTERNAL,
            format!("the parser knows `{name}` but no module runs it"),
        );
        return emit::failed(json, name, &[d], 3);
    };
    let ctx = Ctx {
        json,
        path: leaf_path(name, sub),
    };
    let command = ctx.path.join(" ");
    emit::result(json, &command, (spec.run)(&ctx, sub))
}

/// The command path the matches reach, such as `["config", "show"]`.
fn leaf_path(name: &str, mut m: &ArgMatches) -> Vec<String> {
    let mut path = vec![name.to_owned()];
    while let Some((sub, sub_m)) = m.subcommand() {
        path.push(sub.to_owned());
        m = sub_m;
    }
    path
}

/// `fast-gate` with no command: the short help, or the catalog under `--json`.
fn bare(root: &clap::Command, json: bool) -> Printed {
    if json {
        return emit::result(true, "help", crate::commands::help::for_path(root, &[]));
    }
    let outcome = Outcome::new().text(root.clone().render_help().to_string());
    emit::result(false, "", Ok(outcome))
}

fn parse_error(
    root: &clap::Command,
    e: &clap::Error,
    path: &[String],
    words: &[String],
    json: bool,
) -> Printed {
    match e.kind() {
        ErrorKind::DisplayHelp if json => {
            emit::result(true, "help", crate::commands::help::for_path(root, path))
        }
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            emit::result(false, "", Ok(Outcome::new().text(e.render().to_string())))
        }
        _ => {
            let d = usage_error::diagnostic(e, path, words);
            emit::result(json, &path.join(" "), Err(Failure::from(d)))
        }
    }
}
