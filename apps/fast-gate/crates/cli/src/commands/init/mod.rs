//! Generate a first project config from local manifests.

mod discover;
mod members;

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fast_gate_config::PROJECT_FILE;
use fast_gate_diag::{Diagnostic, Location, codes};
use fast_gate_home::atomic::{self, Written};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

pub const SPEC: Spec = Spec {
    name: "init",
    group: Group::Setup,
    command,
    run,
    docs: &[Doc {
        path: "init",
        examples: &[
            Example {
                run: "fast-gate init",
                does: "Create a starting config in the current project root",
            },
            Example {
                run: "fast-gate init --json",
                does: "Create the config and return the file and its targets as a document",
            },
        ],
        failing: &[Example {
            run: "fast-gate init",
            does: "Exit 2: fast-gate.toml already exists",
        }],
        related: &["check", "plan", "config show"],
        exit_codes: &[
            (0, "a new config was written"),
            (
                2,
                "the destination exists, or the manifests cannot describe runnable targets",
            ),
            (3, "the file could not be written"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/init.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("init")
        .about("Seed fast-gate.toml from local project manifests")
        .long_about(
            "Write a commented fast-gate.toml in the current directory. Run from the project's \
             root. Discover Rust packages listed in Cargo.toml, JavaScript packages declaring a \
             test script in package.json and its workspaces, and a pytest target for pyproject.toml. \
             Discovery reads manifests without running their tools. An existing destination is refused.",
        )
}

fn run(_ctx: &Ctx, _matches: &ArgMatches) -> Result<Outcome, Failure> {
    let root = std::env::current_dir().map_err(|e| {
        Diagnostic::error(
            &codes::cli::CURRENT_DIR,
            format!("cannot read the current folder: {e}"),
        )
    })?;
    let path = root.join(PROJECT_FILE);
    verify_absent(&path)?;
    let output_path = path
        .to_str()
        .ok_or_else(|| members::unreadable(&path, "the project path cannot be written as UTF-8"))?;
    let mut targets = discover::targets(&root)?;
    if targets.is_empty() {
        return Err(Diagnostic::error(
            &codes::config::BAD_VALUE,
            "no targets found in Cargo.toml, package.json workspaces, or pyproject.toml",
        )
        .at(Location::file(&root))
        .next("fast-gate init --help")
        .into());
    }
    name_targets(&mut targets);
    let text = render(&targets)?;
    let durability = publish(&path, &text)?;
    let names: Vec<_> = targets.iter().map(|target| target.name.as_str()).collect();
    let mut outcome = Outcome::new()
        .text(format!(
            "Created {}\nTargets: {}\n",
            path.display(),
            names.join(", ")
        ))
        .field("path", output_path)
        .field("targets", names)
        .next("fast-gate config show");
    if let Written::DurabilityUnknown(e) = durability {
        outcome = outcome.diagnostic(
            Diagnostic::warning(
                &codes::home::HOME_IO,
                format!("the config was written, but its directory could not be flushed: {e}"),
            )
            .at(Location::file(&path))
            .next("fast-gate config show"),
        );
    }
    Ok(outcome)
}

fn verify_absent(path: &Path) -> Result<(), Failure> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(exists(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(members::unreadable(path, e)),
    }
}

fn exists(path: &Path) -> Failure {
    Diagnostic::error(
        &codes::config::BAD_VALUE,
        format!("{} already exists", path.display()),
    )
    .at(Location::file(path))
    .next("fast-gate init --help")
    .into()
}

fn publish(path: &Path, text: &str) -> Result<Written, Failure> {
    match atomic::create_new(path, text.as_bytes()) {
        Ok((true, written)) => Ok(written),
        Ok((false, _)) => Err(exists(path)),
        Err(_) if std::fs::symlink_metadata(path).is_ok() => Err(exists(path)),
        Err(d) => Err(d.into()),
    }
}

struct Target {
    name: String,
    source: PathBuf,
    config: TargetConfig,
}

#[derive(Serialize)]
#[serde(tag = "runner", rename_all = "snake_case")]
enum TargetConfig {
    Rust {
        manifest: PathBuf,
        packages: Vec<String>,
    },
    Command {
        #[serde(skip_serializing_if = "at_root")]
        cwd: PathBuf,
        command: Vec<String>,
    },
}

fn at_root(path: &Path) -> bool {
    path == Path::new(".")
}

impl Target {
    fn rust(name: String, manifest: PathBuf) -> Self {
        Self {
            source: manifest.clone(),
            config: TargetConfig::Rust {
                manifest,
                packages: vec![name.clone()],
            },
            name: target_name("rust", &name),
        }
    }

    fn command(
        prefix: &str,
        name: String,
        cwd: PathBuf,
        command: &[&str],
        source: PathBuf,
    ) -> Self {
        Self {
            name: target_name(prefix, &name),
            source,
            config: TargetConfig::Command {
                cwd,
                command: command.iter().map(|word| (*word).to_owned()).collect(),
            },
        }
    }
}

fn target_name(prefix: &str, name: &str) -> String {
    let normalized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = normalized.trim_matches('-');
    let label = if trimmed.is_empty() {
        "project"
    } else {
        trimmed
    };
    format!("{prefix}-{label}")
}

fn name_targets(targets: &mut [Target]) {
    let mut used = BTreeSet::new();
    for target in targets {
        if used.insert(target.name.clone()) {
            continue;
        }
        for n in 2.. {
            let name = format!("{}-{n}", target.name);
            if used.insert(name.clone()) {
                target.name = name;
                break;
            }
        }
    }
}

fn render(targets: &[Target]) -> Result<String, Failure> {
    let mut text = String::from(
        "# Generated by fast-gate init. All paths are relative to this file.\n\
         # Changes select all default targets until you add explicit ownership rules.\n\
         # Run fast-gate config show to review the settings.\n",
    );
    if targets
        .iter()
        .any(|t| matches!(t.config, TargetConfig::Rust { .. }))
    {
        text.push_str(
            "\n# Rust targets use the installed fast-gate version's default runner.\n\
             # To use Cargo's test harness instead, uncomment both lines.\n\
             # [defaults]\n\
             # rust-runner = \"cargo-test\"\n",
        );
    }
    for target in targets {
        let source = target.source.to_string_lossy();
        let _ = writeln!(
            text,
            "\n# Discovered from {source:?}\n[target.{}]",
            target.name
        );
        let config = toml::to_string(&target.config).map_err(|e| {
            Diagnostic::error(
                &codes::cli::INTERNAL,
                format!("cannot serialize target {}: {e}", target.name),
            )
        })?;
        text.push_str(&config);
    }
    Ok(text)
}
