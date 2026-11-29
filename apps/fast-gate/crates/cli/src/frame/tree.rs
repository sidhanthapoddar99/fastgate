//! The parser: every registered command, with the help sections the frame adds from each `Doc`.
//! Help, the catalog and the parser all come from this one tree, so help cannot drift from the
//! commands.

use super::spec::{Doc, EnvVar, Group, Spec};
use super::{crash, exits, flood};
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
        .overrides_with("json")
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
    root = root
        .subcommand(crash::command())
        .subcommand(flood::command());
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
            .after_long_help(after(doc, spec.env)),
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
            let _ = writeln!(out, "  fast-gate {r}");
        }
    }
    if !env.is_empty() {
        out.push_str("\nEnvironment:\n");
        out.push_str(&environment(env));
    }
    out
}

/// One line per variable, with its marker: `  NAME  meaning [env: NAME] [default: x]`.
pub fn environment(env: &[EnvVar]) -> String {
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
/// skipping flags and the values of flags that take one, until a word that names none.
pub fn path_in_args(root: &Command, args: &[String]) -> Vec<String> {
    let mut cmd = root;
    let mut path = Vec::new();
    let mut words = args.iter().skip(1);
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if word.starts_with('-') {
            if takes_separate_value(cmd, word) {
                words.next();
            }
            continue;
        }
        match cmd.find_subcommand(word) {
            Some(sub) => {
                path.push(word.clone());
                cmd = sub;
            }
            None => break,
        }
    }
    path
}

/// Whether `word`, a flag of `cmd`, takes its value as the next word: `--name value` or `-n value`,
/// not `--name=value` or `-nvalue`.
fn takes_separate_value(cmd: &Command, word: &str) -> bool {
    let arg = if let Some(long) = word.strip_prefix("--") {
        if long.contains('=') {
            return false;
        }
        cmd.get_arguments().find(|a| a.get_long() == Some(long))
    } else {
        let mut chars = word.chars().skip(1);
        match (chars.next(), chars.next()) {
            (Some(c), None) => cmd.get_arguments().find(|a| a.get_short() == Some(c)),
            _ => None,
        }
    };
    arg.is_some_and(|a| a.get_action().takes_values())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_flag_value_is_not_a_command_word() {
        let root = Command::new("fast-gate")
            .arg(Arg::new("config").long("config").short('c'))
            .subcommand(Command::new("home").subcommand(Command::new("status")))
            .subcommand(Command::new("status"));
        let at = |s: &str| path_in_args(&root, &words(s));
        assert_eq!(at("fg --config status home status"), ["home", "status"]);
        assert_eq!(at("fg -c status home"), ["home"]);
        assert_eq!(at("fg --config=x home status"), ["home", "status"]);
        assert_eq!(at("fg -- home"), Vec::<String>::new());
    }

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
                    !["json", "--json", "--version", "--help"].contains(&name.as_str()),
                    "`{cmd}` defines `{name}`, which the frame owns"
                );
            }
        }
    }

    #[test]
    fn json_may_repeat_and_is_read_from_the_parse() {
        let m = tree()
            .try_get_matches_from(["fast-gate", "--json", "explain", "--json"])
            .expect("parses");
        let (_, sub) = m.subcommand().expect("explain");
        assert!(sub.get_flag("json"));
    }
}
