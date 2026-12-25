//! The parser: every registered command, with the help sections the frame adds from each `Doc`.
//! Help, the catalog and the parser all come from this one tree, so help cannot drift from the
//! commands.

use super::spec::{Doc, EnvVar, Group, Spec};
use super::{crash, exits, flood, shorthand};
use crate::commands;
use clap::{Arg, ArgAction, Command};
use std::fmt::Write;

/// The last line of root help, for agents.
pub(crate) const AGENT_LINE: &str =
    "Agent? Run fastgate --skill for the edit loop, output modes and exit codes.";

/// The help layout of every subcommand: an example comes right after the usage line.
const SUB_TEMPLATE: &str =
    "{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}{all-args}{after-help}";

const ROOT_TEMPLATE: &str =
    "{about-with-newline}{usage-heading} {usage}\n{before-help}Options:\n{options}{after-help}";

/// The global `--json` flag.
pub(crate) fn json_arg() -> Arg {
    Arg::new("json")
        .long("json")
        .global(true)
        .action(ArgAction::SetTrue)
        .overrides_with("json")
        .help("Print one JSON document on stdout instead of text")
        .long_help(
            "Print one JSON document on stdout instead of text. It carries schema_version, ok, \
             exit_code, diagnostics and next; an error is the document itself, with ok: false. \
             Without --json, output is text, piped or not.",
        )
}

/// The whole parser, built: subcommands know their full `fastgate …` names.
pub(crate) fn tree() -> Command {
    let mut root = Command::new("fastgate")
        // Enable Clap's version flag. The frame renders the product version on demand.
        .version("")
        .long_about("Selects, builds, tests, lints and caches for every major language.")
        .disable_help_subcommand(true)
        .help_template(ROOT_TEMPLATE)
        .arg(json_arg())
        .arg(
            Arg::new(super::skill::NAME)
                .long("skill")
                .action(ArgAction::SetTrue)
                .help("Print the agent guide for this version"),
        )
        .arg(commands::load_args::config_dir_arg())
        .args(super::folder::args())
        .before_help(groups(false))
        .before_long_help(groups(true))
        .after_long_help(root_after());
    for spec in commands::ALL {
        root = root.subcommand(decorate((spec.command)(), spec, spec.name));
    }
    root = root
        .subcommand(crash::command())
        .subcommand(flood::command());
    root.build();
    root
}

/// The commands in their groups, one line each.
fn groups(long: bool) -> String {
    let shown: Vec<(&Spec, Command)> = commands::ALL
        .iter()
        .map(|spec| (*spec, (spec.command)()))
        .filter(|(_, command)| !command.is_hide_set())
        .collect();
    let names = shown.iter().map(|(spec, _)| spec.name.len());
    let width = names.max().unwrap_or(0);
    let mut out = String::new();
    for group in Group::ALL {
        if !long && !group.in_short_help() {
            continue;
        }
        let mut members = shown.iter().filter(|(s, _)| s.group == group).peekable();
        if members.peek().is_none() {
            continue;
        }
        let _ = writeln!(out, "{}:", group.title());
        for (spec, command) in members {
            let about = command.get_about().map(|a| a.to_string());
            let about = about.unwrap_or_default();
            let _ = writeln!(out, "  {:<width$}  {about}", spec.name);
        }
        if long {
            out.push('\n');
        }
    }
    // `-h` stays within one screen, so the shorthands are in the long help only.
    if long {
        out.push_str(shorthand::HELP);
        out.push('\n');
        out.push_str("Topics (fastgate help <topic>):\n");
        for topic in commands::help::topics::ALL {
            let _ = writeln!(out, "  {:<12}  {}", topic.name, topic.summary);
        }
    }
    out.trim_end().to_owned()
}

fn root_after() -> String {
    format!(
        "Exit codes:\n{}\nPass-through commands keep their child’s own output. Add --json to other commands for a document. Errors print a code; fastgate explain <code> says \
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
                "Run fastgate {path} --help for the exit codes and related commands."
            ))
            .after_long_help(after(doc, spec.env_of(path))),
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

fn after(doc: &Doc, env: &[EnvVar]) -> String {
    let codes = if doc.exit_codes.is_empty() {
        exits::pairs()
    } else {
        doc.exit_codes.to_vec()
    };
    let mut out = format!("Exit codes:\n{}", exits::text(&codes));
    if !doc.related.is_empty() {
        out.push_str("\nRelated:\n");
        for r in doc.related {
            let _ = writeln!(out, "  fastgate {r}");
        }
    }
    if !env.is_empty() {
        out.push_str("\nEnvironment:\n");
        out.push_str(&environment(env));
    }
    out
}

/// One line per variable, with its marker: `  NAME  meaning [env: NAME] [default: x]`.
pub(crate) fn environment(env: &[EnvVar]) -> String {
    let width = env.iter().map(|v| v.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for v in env {
        let _ = write!(out, "  {:<width$}  {} [env: {}]", v.name, v.meaning, v.name);
        if let Some(d) = v.default {
            let _ = write!(out, " [default: {d}]");
        }
        out.push('\n');
    }
    out
}

/// The subcommand at `path`, such as `["config", "show"]`, in the built tree.
pub(crate) fn find<'a>(root: &'a Command, path: &[&str]) -> Option<&'a Command> {
    path.iter()
        .try_fold(root, |cmd, name| cmd.find_subcommand(name))
}

/// Every visible command path in the tree, depth first, such as `config show`.
pub(crate) fn paths(root: &Command) -> Vec<String> {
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
pub(crate) fn spec_of(path: &str) -> Option<&'static Spec> {
    let top = path.split(' ').next()?;
    commands::ALL.iter().copied().find(|s| s.name == top)
}

/// The doc of the command path `path`.
pub(crate) fn doc_of(path: &str) -> Option<&'static Doc> {
    spec_of(path)?.doc(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every argument in a module's own definition, before the frame adds anything.
    fn own_args(cmd: &Command, out: &mut Vec<(String, String)>) {
        for a in cmd.get_arguments() {
            out.push((cmd.get_name().to_owned(), a.get_id().to_string()));
            if let Some(long) = a.get_long() {
                out.push((cmd.get_name().to_owned(), format!("--{long}")));
            }
        }
        for sub in cmd.get_subcommands() {
            own_args(sub, out);
        }
    }

    #[test]
    fn no_module_defines_a_flag_the_frame_owns() {
        for spec in commands::ALL {
            let mut args = Vec::new();
            own_args(&(spec.command)(), &mut args);
            for (cmd, name) in args {
                assert!(
                    ![
                        "json",
                        "--json",
                        "config-dir",
                        "--config-dir",
                        "dir",
                        "--dir",
                        "worktree",
                        "--worktree",
                        "--version",
                        "--help"
                    ]
                    .contains(&name.as_str()),
                    "`{cmd}` defines `{name}`, which the frame owns"
                );
            }
        }
    }

    #[test]
    fn json_may_repeat_and_is_read_from_the_parse() {
        let m = tree()
            .try_get_matches_from(["fastgate", "--json", "explain", "--json"])
            .expect("parses");
        let (_, sub) = m.subcommand().expect("explain");
        assert!(sub.get_flag("json"));
    }
}
