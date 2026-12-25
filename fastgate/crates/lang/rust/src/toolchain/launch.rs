//! The toolchain that a lint tool runs from: the exact release that the project's toolchain file
//! pins, or else the one whose compiler starts in the unit's folder.

use super::asked::{self, Get};
use super::{installed, pin, program_file};
use fastgate_diag::codes::lint::TOOL_MISSING;
use fastgate_lint::language::Toolchain;
use fastgate_lint::run::invoke;
use fastgate_workspace::check::{Tool, Unit};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A toolchain whose programs a lint tool starts by their own paths, so no shim or variable of the
/// shell can choose another one between two calls.
pub(crate) struct Launch {
    /// The toolchain's folder, which has its programs in `bin` and its libraries in `lib`.
    home: PathBuf,
    /// Folders that may hold a program which is not in the toolchain's own folder.
    others: Vec<PathBuf>,
}

impl Launch {
    fn of(home: PathBuf) -> Self {
        let others = Vec::new();
        Self { home, others }
    }

    /// The toolchain whose compiler starts in `cwd` with the variables `get`. Rustup itself says
    /// which that is, so its variable, its overrides, the toolchain file and its default count as
    /// they do for Cargo.
    fn chosen(cwd: &Path, get: &Get<'_>) -> Option<Self> {
        let home = asked::home(cwd, get)?;
        let mut launch = Self::of(home);
        if launch.name().is_none() {
            // A distribution can have a package, and a folder, for each program.
            let search = get("PATH").unwrap_or_default();
            let own = |bin: &PathBuf| {
                bin.is_absolute()
                    && !fastgate_base::forbidden(bin)
                    && !asked::beside_rustup(&bin.join("rustc"))
            };
            launch.others = std::env::split_paths(&search).filter(own).collect();
        }
        Some(launch)
    }

    /// The name that rustup has for the toolchain. `None` for one that rustup did not install.
    fn name(&self) -> Option<&str> {
        let folder = self.home.parent()?.file_name()?;
        (folder == "toolchains").then(|| self.home.file_name()?.to_str())?
    }

    pub(crate) fn rustc(&self) -> PathBuf {
        self.beside("rustc")
    }

    /// The toolchain's program `name`.
    pub(crate) fn beside(&self, name: &str) -> PathBuf {
        let file = program_file(name);
        let own = self.home.join("bin").join(&file);
        let there = |path: &PathBuf| path.is_file();
        let mut others = self.others.iter().map(|bin| bin.join(&file));
        match own.is_file() {
            true => own,
            false => others.find(there).unwrap_or(own),
        }
    }

    fn installed(&self, tool: Tool) -> impl Iterator<Item = PathBuf> {
        programs(tool).iter().map(|(name, _)| self.beside(name))
    }

    /// The first thing that the unit needs and the toolchain lacks, with how to install it.
    fn lacks(&self, unit: &Unit) -> Option<String> {
        let program = |(name, _): &&(&str, &str)| !self.beside(name).is_file();
        if let Some((_, component)) = programs(unit.tool).iter().find(program) {
            return Some(self.without(component, ("component", component)));
        }
        let mut targets = unit
            .args
            .iter()
            .filter_map(|arg| arg.strip_prefix("--target="));
        let library = |triple: &str| self.home.join("lib/rustlib").join(triple).join("lib");
        let triple = targets.find(|triple| !library(triple).is_dir())?;
        let what = format!("standard library for `{triple}`");
        Some(self.without(&what, ("target", triple)))
    }

    fn without(&self, what: &str, (kind, name): (&str, &str)) -> String {
        match self.name() {
            Some(own) => format!(
                "the Rust toolchain `{own}` has no {what}; install it with \
                 `rustup {kind} add {name} --toolchain {own}`"
            ),
            None => format!(
                "the Rust in `{}` has no {what}; install it from where that Rust came",
                self.home.display()
            ),
        }
    }
}

/// The programs that a start of `tool` reads, each with the component of rustup that brings it.
fn programs(tool: Tool) -> &'static [(&'static str, &'static str)] {
    match tool {
        Tool::Clippy => &[
            ("cargo", "cargo"),
            ("cargo-clippy", "clippy"),
            ("clippy-driver", "clippy"),
            ("rustc", "rustc"),
        ],
        _ => &[
            ("rustfmt", "rustfmt"),
            ("cargo", "cargo"),
            ("rustc", "rustc"),
        ],
    }
}

impl Toolchain for Launch {
    fn program(&self, tool: Tool) -> PathBuf {
        self.beside(tool.executable())
    }

    fn files(&self, tool: Tool) -> Vec<PathBuf> {
        self.installed(tool).collect()
    }

    fn apply(&self, command: &mut Command) {
        // The search path the command already has, because it is the one its pass is kept under.
        let set = command.get_envs().find(|(name, _)| *name == "PATH");
        let path = set.and_then(|(_, value)| value).map(OsStr::to_owned);
        let path = path
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        if let Ok(path) = std::env::join_paths(
            std::iter::once(self.home.join("bin")).chain(std::env::split_paths(&path)),
        ) {
            command.env("PATH", path);
        }
        // Cargo keeps what it learns about the compiler only when this names the toolchain's folder.
        // Mise sets the release alone, such as `1.100.1`.
        if let Some(name) = self.name() {
            command.env("RUSTUP_TOOLCHAIN", name);
        }
        command
            .env("RUSTC", self.rustc())
            .env("RUSTC_WRAPPER", "")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
    }
}

/// The toolchain of the unit's folder, with every program and library that the unit's tool needs.
pub(crate) fn launch(unit: &Unit, root: &Path) -> invoke::Result<Launch> {
    launch_with(unit, root, &|name| std::env::var_os(name))
}

fn launch_with(unit: &Unit, root: &Path, get: &Get<'_>) -> invoke::Result<Launch> {
    let missing = |why: String| invoke::error(&TOOL_MISSING, format!("{}: {why}", unit.name));
    let cwd = unit.cwd(root);
    let launch = match pin(&cwd).filter(|channel| is_exact(channel)) {
        Some(channel) => installed(&channel).map(Launch::of).ok_or_else(|| {
            missing(format!(
                "Rust {channel}, which the toolchain file pins, is not installed; install it with \
                 `rustup toolchain install {channel}`"
            ))
        })?,
        None => Launch::chosen(&cwd, get).ok_or_else(|| {
            missing(format!(
                "no Rust is known for `{}`; `rustc --print sysroot` there says why",
                cwd.display()
            ))
        })?,
    };
    match launch.lacks(unit) {
        Some(why) => Err(missing(why)),
        None => Ok(launch),
    }
}

/// Whether `channel` is a whole release, such as `1.100.1`, with or without the system after it.
fn is_exact(channel: &str) -> bool {
    let release = channel.split('-').next().unwrap_or_default();
    let numbers: Vec<_> = release.split('.').map(str::parse::<u32>).collect();
    matches!(numbers[..], [Ok(1), Ok(_), Ok(_)])
}

#[cfg(test)]
mod tests;
