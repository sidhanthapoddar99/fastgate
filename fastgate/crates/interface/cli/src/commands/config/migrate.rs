//! `fastgate config migrate`: brings a project's config files to today's layout and key names.

use crate::commands::load_args::config_file_arg;
use crate::frame::spec::{Doc, Example, Exit, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::migrate::{MigrateOptions, migrate_global, migrate_project};
use fastgate_workspace::config::{CONFIG_DIR, Find};
use std::path::PathBuf;

pub(super) const MIGRATE: Doc = Doc {
    path: "config migrate",
    examples: &[
        Example {
            run: "fastgate config migrate --dry-run",
            does: "Show the unified diff of every file that would change, be made or go, without writing",
        },
        Example {
            run: "fastgate config migrate --check",
            does: "Exit 1 if the project still has the old layout or old keys, without writing",
        },
        Example {
            run: "fastgate config migrate --databases",
            does: "Show each [database.<name>] as a resource file of plain commands, without writing",
        },
    ],
    failing: &[
        Example {
            run: "fastgate config migrate --config missing.toml",
            does: "Exit 2: the named project file does not exist",
        },
        Example {
            run: "fastgate config migrate --global --databases",
            does: "Exit 2: the global fastgate.toml holds no database",
        },
    ],
    related: &["config show", "config schema"],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/config-migrate.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("migrate")
        .about("Convert a project's old config layout and old keys in place, keeping comments")
        .long_about(
            "Convert a project's config to today's layout. Boundaries and targets in fastgate.toml \
             and its includes, .fastgate/boundaries/<name>/settings files and the folder \
             .fastgate/targets/ become one file per boundary, .fastgate/boundaries/<name>.toml, \
             and the ignore list becomes .fastgate/.fastignore. Old key names become the new ones. \
             Comments stay. Nothing is written unless the new files set exactly what the old ones \
             did. Commit the result.",
        )
        .arg(config_file_arg())
        .arg(
            Arg::new("global")
                .long("global")
                .action(ArgAction::SetTrue)
                .conflicts_with("config")
                .help("Migrate the global fastgate.toml instead of project files"),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Print the diff without modifying any file"),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .action(ArgAction::SetTrue)
                .help(
                    "Print the diff without modifying any file and exit 1 if any file would change",
                ),
        )
        .arg(databases_arg())
}

fn databases_arg() -> Arg {
    Arg::new("databases")
        .long("databases")
        .action(ArgAction::SetTrue)
        .conflicts_with("global")
        .help("Show how each [database.<name>] would look as a resource file; writes nothing")
        .long_help(
            "Show how each [database.<name>] would look as a file of plain commands in \
             .fastgate/resources/, with the script they run and the changed targets. It writes \
             nothing: this fastgate still runs a database from its table.",
        )
}

/// The version migrate writes into `min-version`: this fastgate's, or the oldest config it reads
/// when a development build cannot tell its own, because the load refuses anything older either way.
fn written_version(read: Option<&'static str>) -> Option<&'static str> {
    read.or(Some(fastgate_workspace::config::OLDEST_CONFIG))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let opts = MigrateOptions {
        dry_run: m.get_flag("dry-run") || m.get_flag("databases"),
        check: m.get_flag("check"),
        databases: m.get_flag("databases"),
        version: written_version(crate::version::read()),
    };
    let report = if m.get_flag("global") {
        let dir = global_dir(m)?;
        migrate_global(&dir, opts).map_err(Failure)?
    } else {
        let find = match m.get_one::<PathBuf>("config") {
            Some(path) => Find::File(path.clone()),
            None => Find::Upward(std::env::current_dir().map_err(|e| {
                Failure(vec![Diagnostic::error(
                    &codes::cli::INTERNAL,
                    format!("the current folder could not be read: {e}"),
                )])
            })?),
        };
        let home = fastgate_store::locate().ok().map(|home| home.path);
        let user_home = std::env::home_dir();
        migrate_project(&find, home.as_deref(), user_home.as_deref(), opts).map_err(Failure)?
    };
    let (exit, mut diagnostics) = if opts.check && report.has_changes() {
        (
            Exit::Failed,
            vec![Diagnostic::error(
                &codes::config::DEPRECATED_KEY,
                format!(
                    "{} config file(s) still need converting; run `fastgate config migrate`",
                    report.files.len()
                ),
            )],
        )
    } else {
        (Exit::Passed, Vec::new())
    };
    diagnostics.extend(report.warnings.iter().cloned());
    let text = render_text(&report, opts);
    let mut out = Outcome::new()
        .text(text)
        .field("changed", report.has_changes())
        .field("dry_run", opts.dry_run || opts.check)
        .field("files", &report.files)
        .field("extra_json_old_keys", &report.extra_json_old_keys)
        .field("unbounded_targets", &report.unbounded_targets)
        .diagnostics(diagnostics)
        .exit(exit);
    if let Some(note) = report.global_note {
        out = out.field("global_note", note);
    }
    Ok(out)
}

fn global_dir(m: &ArgMatches) -> Result<PathBuf, Failure> {
    if let Some(dir) = m.try_get_one::<String>(CONFIG_DIR.key).ok().flatten() {
        return Ok(PathBuf::from(dir));
    }
    if let Ok(dir) = std::env::var(CONFIG_DIR.env)
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    Ok(fastgate_store::locate()?.path)
}

fn render_text(
    report: &fastgate_workspace::config::migrate::MigrateReport,
    opts: MigrateOptions,
) -> String {
    let mut text = String::new();
    if report.files.is_empty() {
        text.push_str(match opts.databases {
            true => "the config names no database; nothing would change\n",
            false => "the config has today's layout and keys; nothing changed\n",
        });
    } else {
        for file in &report.files {
            text.push_str(&file.diff);
        }
        if opts.dry_run || opts.check {
            text.push_str("dry run: no files were modified\n");
        } else {
            text.push_str(&format!(
                "migrated {} file(s); run `fastgate check`, then commit them\n",
                report.files.len()
            ));
        }
    }
    if !report.extra_json_old_keys.is_empty() {
        text.push_str("fastgate.extra.json is not rewritten automatically; old keys found:\n");
        for item in &report.extra_json_old_keys {
            let to = match &item.new_key {
                Some(new) => format!("-> {new}"),
                None => "goes, and nothing took its place".to_owned(),
            };
            let file = item.file.display();
            text.push_str(&format!("  {} {to} ({file})\n", item.old_key));
        }
    }
    if let Some(who) = some_of(&report.unbounded_targets) {
        text.push_str(&format!(
            "note: a limit above one thread goes from {who}. If a service that such a suite starts \
             has a fixed size, give it room for all workers\n"
        ));
    }
    if let Some(note) = report.global_note {
        text.push_str(&format!("note: {note}\n"));
    }
    text
}

/// The first of `targets`, and how many more there are.
fn some_of(targets: &[String]) -> Option<String> {
    const SHOWN: usize = 3;
    let first = targets.iter().take(SHOWN).map(|name| format!("`{name}`"));
    let shown = first.reduce(|all, name| format!("{all}, {name}"))?;
    Some(match targets.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    })
}

#[cfg(test)]
mod tests {
    use super::written_version;
    use fastgate_workspace::config::OLDEST_CONFIG;

    /// A build that cannot tell its version still refuses a config older than it reads, so
    /// migrate must still raise one, or `fastgate check` and migrate would send the user in a loop.
    #[test]
    fn a_build_that_cannot_tell_its_version_writes_the_oldest_it_reads() {
        assert_eq!(written_version(None), Some(OLDEST_CONFIG));
        assert_eq!(written_version(Some("9.0.0")), Some("9.0.0"));
    }
}
