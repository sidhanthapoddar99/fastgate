//! The Rust that the project's toolchain file pins wins over the one the shell chooses. Rustup reads
//! `RUSTUP_TOOLCHAIN` and a folder's override before the file, and a version manager's shim sets the
//! variable itself, so each of them could make a run green on a Rust the project does not use.

use crate::toolchain::{self, compiler};
use fastgate_workspace::config::{Config, Run, RunKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const VARIABLE: &str = "RUSTUP_TOOLCHAIN";

/// The compiler of the shell that the pinned one replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aside {
    pub pinned: String,
    pub used: String,
    /// What chose it, in words.
    pub chose: String,
    /// The value of [`VARIABLE`] that names it, when the shell gives one.
    pub named: Option<String>,
}

/// The variables that make every Cargo the pinned one, and what they replace, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinned {
    pub variables: BTreeMap<String, String>,
    pub aside: Option<Aside>,
}

/// Whether the project's own config chooses the compiler of `run`: a variable of the target's, or
/// the shell's, when the project passes it on.
pub fn project_chooses(config: &Config, run: &Run) -> bool {
    let names = [VARIABLE, "RUSTC", "CARGO_BUILD_RUSTC"];
    passes(config) || names.iter().any(|name| run.env.contains_key(*name))
}

fn passes(config: &Config) -> bool {
    config.pass_env.iter().any(|name| name == VARIABLE)
}

/// What makes the project's pinned release the one of every Cargo that starts from this process.
/// `None` when no release is pinned, when the folders of the Rust targets do not share one pin, when
/// the project passes the shell's choice on, and when no toolchain can be the pinned one, as with a
/// `RUSTC` in the shell. The shell's compiler then stays.
pub fn settle(root: &Path, config: &Config) -> Option<Pinned> {
    if passes(config) {
        return None;
    }
    let (folder, channel) = one_pin(root, config)?;
    let toolchain = toolchain::installed(&channel);
    let (shell, pinned) = std::thread::scope(|threads| {
        let shell = threads.spawn(|| compiler(&folder, &BTreeMap::new()));
        let rustc = toolchain.as_ref().map(|at| at.join("bin/rustc"));
        let pinned =
            rustc.and_then(|rustc| toolchain::query_rustc_version(&folder, rustc.as_os_str(), &[]));
        (shell.join().ok().flatten(), pinned)
    });
    // Cargo keeps what it learns about the compiler only when the variable names the folder.
    let name = toolchain.as_deref().and_then(Path::file_name);
    let name = name.map_or_else(
        || channel.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    let variable = BTreeMap::from([(VARIABLE.to_owned(), name)]);
    let shell = shell?;
    if pinned.as_ref() == Some(&shell) {
        return Some(Pinned {
            variables: variable,
            aside: None,
        });
    }
    let past_shims = || past_shims(&folder, &variable);
    let gives = |set: &BTreeMap<String, String>| compiler(&folder, set) == pinned;
    let (variables, shim) = match pinned {
        Some(_) if gives(&variable) => (variable, None),
        Some(_) => (past_shims().filter(gives)?, first_rustc(&folder)),
        // The pinned toolchain is not installed. Rustup says so and how to install it, which is
        // right, because the shell's compiler would answer for another one.
        None => {
            toolchain::off_pin(&folder, &shell)?;
            (
                past_shims()?,
                first_rustc(&folder).filter(|at| !beside_rustup(at)),
            )
        }
    };
    let pinned = pinned.as_deref().map_or(channel, release);
    Some(Pinned {
        variables,
        aside: Some(Aside::new(pinned, release(&shell), shim)),
    })
}

impl Aside {
    /// `shim` is the program that chose `used`, when it was no setting of rustup's.
    fn new(pinned: String, used: String, shim: Option<PathBuf>) -> Self {
        let named = std::env::var(VARIABLE).ok();
        let named = named.filter(|name| !name.is_empty() && shim.is_none());
        let chose = match (&named, shim) {
            (Some(name), _) => format!("`{VARIABLE}={name}` in this shell"),
            (None, Some(shim)) => format!("the shim `{}`", shim.display()),
            (None, None) => "a `rustup override` of the folder".to_owned(),
        };
        Self {
            pinned,
            used,
            chose,
            named,
        }
    }
}

/// The one release that the folders work starts in pin, with the first such folder. A folder that
/// starts a Rust target must pin it; any other may pin nothing.
fn one_pin(root: &Path, config: &Config) -> Option<(PathBuf, String)> {
    let mut folders = BTreeMap::from([(root, false)]);
    for run in config.runs.values() {
        let rust = matches!(run.kind, RunKind::Rust(_));
        *folders
            .entry(run.cwd.as_deref().unwrap_or(root))
            .or_default() |= rust;
    }
    let mut found: Option<(PathBuf, String)> = None;
    for (folder, rust) in folders {
        match toolchain::pin(folder).filter(|channel| names_a_release(channel)) {
            Some(channel) if found.as_ref().is_some_and(|(_, other)| *other != channel) => {
                return None;
            }
            Some(channel) => {
                found.get_or_insert((folder.to_owned(), channel));
            }
            None if rust => return None,
            None => {}
        }
    }
    found
}

/// Whether `channel` always names the same compiler: a release, or a channel of one day.
fn names_a_release(channel: &str) -> bool {
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let year = |part: &str| part.len() == 4 && digits(part);
    channel.starts_with(|c: char| c.is_ascii_digit()) || channel.split('-').nth(1).is_some_and(year)
}

/// `variables` with the folder of rustup's own programs first on the search path, where they come
/// before a shim that sets the toolchain itself. They still take `+<toolchain>`.
fn past_shims(
    folder: &Path,
    variables: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let search = std::env::var_os("PATH")?;
    let home = toolchain::home(folder, |name| std::env::var_os(name)).map(|home| home.join("bin"));
    let bin = home.into_iter().chain(std::env::split_paths(&search));
    let mut bin = bin.filter(|bin| bin.is_absolute());
    let bin = bin.find(|bin| beside_rustup(&bin.join("rustc")))?;
    let entries = std::iter::once(bin).chain(std::env::split_paths(&search));
    let search: OsString = std::env::join_paths(entries).ok()?;
    let mut variables = variables.clone();
    variables.insert("PATH".to_owned(), search.into_string().ok()?);
    Some(variables)
}

/// Whether `rustc` is one of rustup's own programs, which read its settings.
fn beside_rustup(rustc: &Path) -> bool {
    let Some(bin) = rustc.parent() else {
        return false;
    };
    let has = |name| {
        fastgate_base::executable::candidates(bin, bin.as_os_str(), name)
            .any(|at| fastgate_base::executable::is_executable(&at))
    };
    has("rustup") && has("cargo") && has("rustc")
}

fn first_rustc(folder: &Path) -> Option<PathBuf> {
    let search = std::env::var_os("PATH")?;
    fastgate_base::executable::candidates(folder, &search, "rustc")
        .find(|at| fastgate_base::executable::is_executable(at))
}

/// The release that a compiler says it is, with its day when it is no plain release.
fn release(said: &str) -> String {
    let line = |name: &str| said.lines().find_map(|line| line.strip_prefix(name));
    let release = line("release: ").unwrap_or("unknown").trim();
    match line("commit-date: ") {
        Some(day) if release.contains('-') => format!("{release} of {}", day.trim()),
        _ => release.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{names_a_release, release};

    #[test]
    fn a_pin_names_the_same_compiler_every_day() {
        for channel in ["1.100.0", "1.100", "1.100.0-x86_64-unknown-linux-gnu"] {
            assert!(names_a_release(channel), "{channel}");
        }
        for channel in ["nightly-2026-12-01", "beta-2026-12-01-aarch64-apple-darwin"] {
            assert!(names_a_release(channel), "{channel}");
        }
        for channel in [
            "stable",
            "nightly",
            "stable-x86_64-unknown-linux-gnu",
            "mine",
        ] {
            assert!(!names_a_release(channel), "{channel}");
        }
    }

    #[test]
    fn a_nightly_is_named_with_its_day() {
        let said = |release: &str| format!("rustc\ncommit-date: 2026-11-30\nrelease: {release}\n");
        assert_eq!(release(&said("1.100.0")), "1.100.0");
        assert_eq!(
            release(&said("1.102.0-nightly")),
            "1.102.0-nightly of 2026-11-30"
        );
    }
}
