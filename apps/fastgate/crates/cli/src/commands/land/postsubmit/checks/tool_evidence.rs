//! A case result can support attribution only in the batch's proved tool environment.

use crate::commands::run::warm::resolve_program;
use fastgate_config::{Loaded, RunKind};
use fastgate_diag::{Diagnostic, Result, codes::run::POSTSUBMIT_TOOLS};
use fastgate_process::client::{self, Capture};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod overrides;
pub(super) use overrides::runner_environment;

const RECEIPT: &str = "postsubmit-tools.json";
const MISE_FILES: [&str; 2] = [".mise.toml", "mise.toml"];
const TOOL_FILES: [&str; 4] = [
    ".mise.toml",
    "mise.toml",
    "rust-toolchain.toml",
    "rust-toolchain",
];
const LIMIT: usize = 64 * 1024;
const PROBE_BUDGET: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::commands::land) enum Probe {
    Cargo,
    Nextest,
    Rustc,
    Go,
    Bun,
    Jq,
    Wild,
}

impl Probe {
    fn command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Cargo => ("cargo", &["--version"]),
            Self::Nextest => ("cargo", &["nextest", "--version"]),
            Self::Rustc => ("rustc", &["--version"]),
            Self::Go => ("go", &["version"]),
            Self::Bun => ("bun", &["--version"]),
            Self::Jq => ("jq", &["--version"]),
            Self::Wild => ("wild", &["--version"]),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Evidence {
    environment: [u8; 32],
    tools: BTreeMap<Probe, [u8; 32]>,
}

/// Plan the same probes for full and exact-case runs, regardless of the case filter.
pub(super) fn planned(loaded: &Loaded) -> Result<Vec<Probe>> {
    let mut tools = declared(&loaded.root)?;
    for name in crate::runview::automatic_tests(loaded) {
        let run = &loaded.config.runs[name];
        if let RunKind::Parts(parts) = &run.kind {
            for part in parts {
                tools.extend(runner(&loaded.config.runs[part].kind));
            }
        } else {
            tools.extend(runner(&run.kind));
        }
    }
    Ok(tools.into_iter().collect())
}

fn runner(kind: &RunKind) -> &'static [Probe] {
    match kind {
        RunKind::Nextest(config) if !config.embedded => {
            &[Probe::Cargo, Probe::Rustc, Probe::Nextest]
        }
        RunKind::CargoTest(_) | RunKind::Nextest(_) => &[Probe::Cargo, Probe::Rustc],
        RunKind::Go(_) => &[Probe::Go],
        _ => &[],
    }
}

fn declared(root: &Path) -> Result<BTreeSet<Probe>> {
    let mut tools = BTreeSet::new();
    for name in MISE_FILES {
        let Some(bytes) = read(&root.join(name))? else {
            continue;
        };
        let table = std::str::from_utf8(&bytes)
            .map_err(|why| fault(format!("cannot read {name}: {why}")))?
            .parse::<toml::Table>()
            .map_err(|_| fault(format!("cannot parse the tool declarations in {name}")))?;
        let Some(entries) = table.get("tools").and_then(toml::Value::as_table) else {
            continue;
        };
        for tool in entries.keys() {
            let probes = match tool.as_str() {
                "rust" => &[Probe::Cargo, Probe::Rustc][..],
                "cargo-nextest" | "github:nextest-rs/nextest" => &[Probe::Nextest],
                "go" => &[Probe::Go],
                "bun" => &[Probe::Bun],
                "jq" => &[Probe::Jq],
                "wild" | "github:wild-linker/wild" => &[Probe::Wild],
                _ => continue,
            };
            tools.extend(probes.iter().copied());
        }
    }
    Ok(tools)
}

/// Prove startup outside the checkout, as required by tests whose fixtures change cwd and HOME.
pub(super) fn record(reports: &Path, tools: &[Probe], runner_environment: [u8; 32]) -> Result<()> {
    let root = std::env::current_dir().map_err(|why| fault(why.to_string()))?;
    let directory = tempfile::tempdir_in(reports).map_err(|why| fault(why.to_string()))?;
    let path = std::env::var_os("PATH");
    let tools = tools
        .iter()
        .map(|&probe| {
            identity(probe, directory.path(), path.as_deref()).map(|identity| (probe, identity))
        })
        .collect::<Result<_>>()?;
    let environment = environment(&root, runner_environment)?;
    save(reports, &Evidence { environment, tools })
}

/// The declarations must agree before activation can use the original checkout as its anchor.
pub(super) fn declaration_digest(root: &Path) -> Result<[u8; 32]> {
    let mut digest = Sha256::new();
    for name in TOOL_FILES {
        if let Some(bytes) = read(&root.join(name))? {
            field(&mut digest, name.as_bytes());
            field(&mut digest, &bytes);
        }
    }
    Ok(digest.finalize().into())
}

fn environment(root: &Path, runner_environment: [u8; 32]) -> Result<[u8; 32]> {
    let mut digest = Sha256::new();
    digest.update(declaration_digest(root)?);
    digest.update(runner_environment);
    for name in [
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "MISE_DATA_DIR",
        "JAVA_HOME",
        "GOROOT",
    ] {
        field(&mut digest, name.as_bytes());
        let value = std::env::var_os(name);
        digest.update([u8::from(value.is_some())]);
        if let Some(value) = value {
            tool_path(&mut digest, root, Path::new(&value));
        }
    }
    Ok(digest.finalize().into())
}

fn tool_path(digest: &mut Sha256, root: &Path, path: &Path) {
    let relative = path.strip_prefix(root).ok();
    digest.update([u8::from(relative.is_some())]);
    field(
        digest,
        relative.unwrap_or(path).as_os_str().as_encoded_bytes(),
    );
}

fn field(digest: &mut Sha256, value: &[u8]) {
    digest.update((value.len() as u64).to_le_bytes());
    digest.update(value);
}

fn identity(probe: Probe, directory: &Path, path: Option<&std::ffi::OsStr>) -> Result<[u8; 32]> {
    let (name, args) = probe.command();
    let executable = resolve_program(directory, name, path)
        .map_err(|why| fault(format!("cannot resolve {name} in a fresh checkout: {why}")))?;
    let mut command = Command::new(&executable);
    command
        .args(args)
        .current_dir(directory)
        .env("RUSTUP_AUTO_INSTALL", "0");
    fixture_home(&mut command, directory);
    let (status, output) = client::run(&mut command, Capture::Stdout, PROBE_BUDGET)
        .map_err(|why| fault(format!("could not start {name} {}: {why}", args.join(" "))))?;
    if !status.success() || output.is_empty() {
        return Err(fault(format!(
            "{name} {} did not report a version in a fresh checkout ({status})",
            args.join(" "),
        )));
    }
    let resolved = executable
        .canonicalize()
        .map_err(|why| fault(why.to_string()))?;
    let mut digest = Sha256::new();
    field(&mut digest, resolved.as_os_str().as_encoded_bytes());
    field(&mut digest, &output);
    Ok(digest.finalize().into())
}

fn fixture_home(command: &mut Command, directory: &Path) {
    if let Some(home) = std::env::home_dir() {
        for (name, fallback) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            let path =
                std::env::var_os(name).unwrap_or_else(|| home.join(fallback).into_os_string());
            command.env(name, path);
        }
    }
    command.env("HOME", directory);
}

pub(super) fn require(reports: &Path) -> Result<()> {
    load(reports).map(drop)
}

/// Freeze the original tool proof before reading case verdicts. Every replay must match it.
pub(super) fn bind(reports: &Path, context: &Path, replay: bool) -> Result<()> {
    let proof = load(reports)?;
    if !replay {
        return save(context, &proof);
    }
    if load(context)? != proof {
        return Err(fault(
            "the replay and the original run used different tool environments",
        ));
    }
    Ok(())
}

fn load(directory: &Path) -> Result<Evidence> {
    let path = directory.join(RECEIPT);
    let bytes =
        read(&path)?.ok_or_else(|| fault("the postsubmit worker did not prove tool startup"))?;
    serde_json::from_slice(&bytes)
        .map_err(|why| fault(format!("could not read the tool proof: {why}")))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    fastgate_home::regular::read(path, LIMIT)
        .map_err(|why| fault(format!("cannot read {}: {why:?}", path.display())))
}

fn save(directory: &Path, evidence: &Evidence) -> Result<()> {
    let bytes = serde_json::to_vec(evidence).map_err(|why| fault(why.to_string()))?;
    let (created, _) = fastgate_home::atomic::create_new(&directory.join(RECEIPT), &bytes)
        .map_err(|why| fault(why.to_string()))?;
    if !created {
        return Err(fault("a postsubmit tool proof already exists"));
    }
    Ok(())
}

fn fault(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&POSTSUBMIT_TOOLS, cause).into()
}

#[cfg(test)]
mod tests;
