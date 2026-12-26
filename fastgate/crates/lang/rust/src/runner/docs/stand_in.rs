//! The program Cargo starts as `rustdoc` in the one call that runs a target's doctests.
//!
//! That call selects the same packages as the target's own build, because another selection can
//! mean other features, and Cargo would then build the same crates again. But `cargo test --doc`
//! also runs the libraries whose manifest turns doctests off, and rustdoc never says which package
//! it tests. So this program skips the packages nobody asked for, prints a line that places what
//! follows, and then becomes the real rustdoc.

use super::Planned;
use fastgate_base::env::DOCTEST_PACKAGES_ENV;
use fastgate_run::contract::RunCtx;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};

const RUSTDOC: &str = "RUSTDOC";
/// What opens the output of one package: this line with the package's place in the list.
pub(super) const OPENS: &str = "fastgate: doctests of package ";
pub(super) const SKIPS: &str = "fastgate: omitted doctest suite ";
pub(super) const UNKNOWN: &str = "fastgate: unknown doctest package";

pub(super) struct StandIn {
    pub env: [(String, String); 2],
    pub skipped: BTreeSet<usize>,
}

/// The most bytes of package folders that fit in one variable: Windows holds a whole environment
/// in 32 KiB, and Linux one variable in 128 KiB.
const MOST: usize = if cfg!(windows) { 16 << 10 } else { 120 << 10 };

/// The variables that put this program between Cargo and rustdoc for the planned packages. `None` when the
/// project names a rustdoc of its own, whose place this program must not take, or when the list
/// does not fit: then each package needs its own call.
pub(super) fn environment(ctx: &RunCtx<'_>, planned: &Planned<'_>) -> Option<StandIn> {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let get = |name: &str| ctx.launcher.variable_os(name);
    if names_rustdoc(cwd, get) {
        return None;
    }
    let (list, skipped) = folders(planned)?;
    let program = fastgate_base::own_program::startable().ok()?;
    (list.len() <= MOST).then_some(StandIn {
        env: [
            (RUSTDOC.to_owned(), program.to_str()?.to_owned()),
            (DOCTEST_PACKAGES_ENV.to_owned(), list),
        ],
        skipped,
    })
}

/// The package ID decides membership. Cargo gives rustdoc the manifest folder, even for a
/// renamed library. Keep the declared order so the reader can check every missing suite.
fn folders(planned: &Planned<'_>) -> Option<(String, BTreeSet<usize>)> {
    let own = planned
        .asked
        .get()
        .and(planned.own.as_ref())
        .filter(|ids| !ids.is_empty());
    let mut skipped = BTreeSet::new();
    let mut folders = Vec::new();
    for (place, package) in planned.doc_packages.iter().enumerate() {
        let folder = package.folder.to_str()?;
        if own.is_some_and(|ids| !ids.contains(&package.spec)) {
            skipped.insert(place);
            folders.push(format!("-{folder}"));
        } else {
            folders.push(folder.to_owned());
        }
    }
    if !skipped.is_empty() {
        // Cargo also calls rustdoc for disabled libraries and other members of a shared build.
        // Distinguish them from a package absent from the metadata, which ends narrowing.
        let mut known = BTreeSet::new();
        for pkg in &planned.metadata.packages {
            let folder = pkg.manifest_path.parent()?;
            if !folder.is_absolute() || !known.insert(folder) {
                return None;
            }
        }
        for package in planned.doc_packages {
            if !known.remove(package.folder.as_path()) {
                return None;
            }
        }
        for folder in known {
            folders.push(format!("+{}", folder.to_str()?));
        }
    }
    if folders.iter().any(|path| path.contains(['\r', '\n'])) {
        return None;
    }
    Some((folders.join("\n"), skipped))
}

/// A plus names a known folder outside the suite list. A minus marks a suite to omit.
fn marker(asked: &str, folder: &str) -> Option<(String, bool)> {
    let mut narrowed = false;
    for (i, entry) in asked.lines().enumerate() {
        if entry == folder {
            return Some((format!("{OPENS}{i}"), true));
        }
        if let Some(skipped) = entry.strip_prefix('-') {
            narrowed = true;
            if skipped == folder {
                return Some((format!("{SKIPS}{i}"), false));
            }
        }
        if entry.strip_prefix('+') == Some(folder) {
            return None;
        }
    }
    narrowed.then(|| (UNKNOWN.to_owned(), false))
}

/// Whether a variable or a Cargo config names the rustdoc Cargo starts. One that cannot be read may.
fn names_rustdoc(cwd: &Path, get: impl Fn(&str) -> Option<OsString>) -> bool {
    [RUSTDOC, "CARGO_BUILD_RUSTDOC"]
        .iter()
        .any(|name| get(name).is_some())
        || crate::inputs::cargo::names_build(cwd, &get, "rustdoc")
}

/// Runs this process as Cargo's rustdoc, when it is one.
pub(in crate::runner) fn dispatch() -> Option<ExitCode> {
    let asked = std::env::var(DOCTEST_PACKAGES_ENV).ok()?;
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if arguments.iter().any(|argument| argument == "--test") {
        let folder = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        let Some((line, run)) = marker(&asked, &folder) else {
            return Some(ExitCode::SUCCESS);
        };
        let mut output = std::io::stdout();
        if writeln!(output, "{line}")
            .and_then(|()| output.flush())
            .is_err()
        {
            return Some(ExitCode::FAILURE);
        }
        if !run {
            return Some(ExitCode::SUCCESS);
        }
    }
    let mut rustdoc = Command::new("rustdoc");
    // A doctest sees the environment it would see without this program. Cargo passed the version
    // managers' ask-only settings down; they are set again so rustdoc never installs a toolchain.
    rustdoc
        .args(arguments)
        .env_remove(DOCTEST_PACKAGES_ENV)
        .env_remove(RUSTDOC)
        .envs(fastgate_base::env::ASK_ONLY);
    let why = crate::toolchain::become_it(&mut rustdoc);
    eprintln!("fastgate: rustdoc could not start: {why}");
    Some(ExitCode::FAILURE)
}
