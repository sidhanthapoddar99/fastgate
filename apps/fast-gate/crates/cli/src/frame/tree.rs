//! The parser: every registered command, with the help sections the frame adds from each `Doc`.
//! Help, the catalog and the parser all come from this one tree, so help cannot drift from the
//! commands.

use super::exits;
use super::spec::{Doc, Group, Spec};
use crate::commands;
use clap::{Arg, ArgAction, Command};
use std::fmt::Write;

/// The last line of root help, for agents.
pub const AGENT_LINE: &str =
    "Agent? Run: fast-gate help --json for every command, flag, default and example.";

/// The help layout of every subcommand: an example comes right after the usage line.
const SUB_TEMPLATE: &str =
    "{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}{all-args}{after-help}";

const ROOT_TEMPLATE: &str =
    "{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}Options:\n{options}{after-help}";

/// The global `--json` flag.
pub fn json_arg() -> Arg {
    Arg::new("json")
        .long("json")
        .global(true)
        .action(ArgAction::SetTrue)
        .help("Print one JSON document on stdout instead of text")
        .long_help(
            "Print one JSON document on stdout instead of text. It carries schema_version, ok, \
             exit_code, diagnostics and next; an error is the document itself, with ok: false. \
             Without --json, output is text, piped or not.",
        )
}

/// The whole parser, built: subcommands know their full `fast-gate …` names.
pub fn tree() -> Command {
    let mut root = Command::new("fast-gate")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Selects, builds, tests, lints and caches for every major language.")
        .disable_help_subcommand(true)
        .help_template(ROOT_TEMPLATE)
        .arg(json_arg())
        .before_help(groups(false))
        .before_long_help(groups(true))
        .after_help("Run fast-gate <command> -h for one command, --help for its full page.")
        .after_long_help(root_after());
    for spec in commands::ALL {
        root = root.subcommand(decorate((spec.command)(), spec, spec.name));
    }
    root.build();
    root
}

/// The commands in their groups, one line each.
fn groups(long: bool) -> String {
    let width = commands::ALL
        .iter()
        .map(|s| s.name.len())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for group in Group::ALL {
        let members: Vec<&Spec> = commands::ALL
            .iter()
            .copied()
            .filter(|s| s.group == group)
            .collect();
        if members.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{}:", group.title());
        for spec in members {
            let about = (spec.command)()
                .get_about()
                .map(|a| a.to_string())
                .unwrap_or_default();
            let _ = writeln!(out, "  {:<width$}  {about}", spec.name);
        }
        out.push('\n');
    }
    if long {
        out.push_str("Topics (fast-gate help <topic>):\n");
        for topic in commands::help::topics::ALL {
            let _ = writeln!(out, "  {:<12}  {}", topic.name, topic.summary);
        }
    }
    out.trim_end().to_owned()
}

fn root_after() -> String {
    format!(
        "Exit codes:\n{}\nEvery command takes --json. Errors print a code; fast-gate explain <code> says \
         what it means and how to fix it.\n\n{AGENT_LINE}",
        exits::text(&exits::pairs())
    )
}

/// Adds the frame's help sections to `cmd` and each of its subcommands.
fn decorate(mut cmd: Command, spec: &Spec, path: &str) -> Command {
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_owned())
        .collect();
    for name in names {
        let sub_path = format!("{path} {name}");
        cmd = cmd.mut_subcommand(&name, |sub| decorate(sub, spec, &sub_path));
    }
    cmd = cmd.help_template(SUB_TEMPLATE);
    match spec.doc(path) {
        Some(doc) => cmd
            .before_help(examples(doc))
            .after_help(format!(
                "Run fast-gate {path} --help for the exit codes and related commands."
            ))
            .after_long_help(after(doc)),
        None => cmd,
    }
}

fn examples(doc: &Doc) -> String {
    let mut out = String::from("Examples:\n");
    for e in doc.examples {
        let _ = writeln!(out, "  {}\n      {}", e.run, e.does);
    }
    out.trim_end().to_owned()
}

fn after(doc: &Doc) -> String {
    let codes = if doc.exit_codes.is_empty() {
        exits::pairs()
    } else {
        doc.exit_codes.to_vec()
    };
    let mut out = format!("Exit codes:\n{}", exits::text(&codes));
    if !doc.related.is_empty() {
        out.push_str("\nRelated:\n");
        for r in doc.related {
            let _ = writeln!(out, "  fast-gate {r}");
        }
    }
    out
}

/// The subcommand at `path`, such as `["config", "show"]`, in the built tree.
pub fn find<'a>(root: &'a Command, path: &[&str]) -> Option<&'a Command> {
    path.iter()
        .try_fold(root, |cmd, name| cmd.find_subcommand(name))
}

/// Every visible command path in the tree, depth first, such as `config show`.
pub fn paths(root: &Command) -> Vec<String> {
    fn walk(cmd: &Command, prefix: &str, out: &mut Vec<String>) {
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            let path = if prefix.is_empty() {
                sub.get_name().to_owned()
            } else {
                format!("{prefix} {}", sub.get_name())
            };
            out.push(path.clone());
            walk(sub, &path, out);
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out
}

/// The registered module that defines the command path `path`.
pub fn spec_of(path: &str) -> Option<&'static Spec> {
    let top = path.split(' ').next()?;
    commands::ALL.iter().copied().find(|s| s.name == top)
}

/// The doc of the command path `path`.
pub fn doc_of(path: &str) -> Option<&'static Doc> {
    spec_of(path)?.doc(path)
}

/// The command path an argument list names: each word that names a subcommand of the one before,
/// skipping flags, until a word that names none.
pub fn path_in_args(root: &Command, args: &[String]) -> Vec<String> {
    let mut cmd = root;
    let mut path = Vec::new();
    for arg in args.iter().skip(1) {
        if arg == "--" {
            break;
        }
        if arg.starts_with('-') {
            continue;
        }
        match cmd.find_subcommand(arg) {
            Some(sub) => {
                path.push(arg.clone());
                cmd = sub;
            }
            None => break,
        }
    }
    path
}
