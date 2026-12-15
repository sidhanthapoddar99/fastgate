//! The program Cargo starts as `rustdoc` in the one call that runs a target's doctests.
//!
//! That call selects the same packages as the target's own build, because another selection can
//! mean other features, and Cargo would then build the same crates again. But `cargo test --doc`
//! also runs the libraries whose manifest turns doctests off, and rustdoc never says which package
//! it tests. So this program skips the packages nobody asked for, prints a line that places what
//! follows, and then becomes the real rustdoc.

use super::DocPackage;
use fastgate_base::env::DOCTEST_PACKAGES_ENV;
use fastgate_run::contract::RunCtx;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};

const RUSTDOC: &str = "RUSTDOC";
/// What opens the output of one package: this line with the package's place in the list.
pub(super) const OPENS: &str = "fastgate: doctests of package ";
/// The most bytes of package folders that fit in one variable: Windows holds a whole environment
/// in 32 KiB, and Linux one variable in 128 KiB.
const MOST: usize = if cfg!(windows) { 16 << 10 } else { 120 << 10 };

/// The variables that put this program between Cargo and rustdoc for `packages`. `None` when the
/// project names a rustdoc of its own, whose place this program must not take, or when the list
/// does not fit: then each package needs its own call.
pub(super) fn environment(
    ctx: &RunCtx<'_>,
    packages: &[DocPackage],
) -> Option<[(String, String); 2]> {
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    let get = |name: &str| {
        let own = ctx.launcher.configured_environment(name);
        own.map(OsString::from).or_else(|| std::env::var_os(name))
    };
    if names_rustdoc(cwd, get) {
        return None;
    }
    let folders: Option<Vec<&str>> = packages.iter().map(|one| one.folder.to_str()).collect();
    let folders = folders?;
    let list = folders.join("\n");
    let program = std::env::current_exe().ok()?;
    let fits = list.len() <= MOST && list.lines().count() == folders.len();
    fits.then_some([
        (RUSTDOC.to_owned(), program.to_str()?.to_owned()),
        (DOCTEST_PACKAGES_ENV.to_owned(), list),
    ])
}

/// Whether a variable or a Cargo config names the rustdoc Cargo starts. One that cannot be read may.
fn names_rustdoc(cwd: &Path, get: impl Fn(&str) -> Option<OsString>) -> bool {
    let mut named = [RUSTDOC, "CARGO_BUILD_RUSTDOC"]
        .iter()
        .any(|name| get(name).is_some());
    let mut configs = crate::inputs::cargo::Sources::default();
    let read = configs.collect(cwd, &get, |_, config| {
        named |= config
            .get("build")
            .is_some_and(|build| build.get("rustdoc").is_some());
        Ok(())
    });
    named || read.is_err()
}

/// Runs this process as Cargo's rustdoc, when it is one.
pub(in crate::runner) fn dispatch() -> Option<ExitCode> {
    let asked = std::env::var(DOCTEST_PACKAGES_ENV).ok()?;
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if arguments.iter().any(|argument| argument == "--test") {
        let folder = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        let Some(place) = asked.lines().position(|one| one == folder) else {
            return Some(ExitCode::SUCCESS);
        };
        let mut output = std::io::stdout();
        if writeln!(output, "{OPENS}{place}")
            .and_then(|()| output.flush())
            .is_err()
        {
            return Some(ExitCode::FAILURE);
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
    let why = become_it(&mut rustdoc);
    eprintln!("fastgate: rustdoc could not start: {why}");
    Some(ExitCode::FAILURE)
}

#[cfg(unix)]
fn become_it(rustdoc: &mut Command) -> std::io::Error {
    fastgate_base::launch::replace(rustdoc)
}

/// Windows cannot replace a running program, so rustdoc runs as a child and its code is passed on.
#[cfg(not(unix))]
fn become_it(rustdoc: &mut Command) -> std::io::Error {
    match fastgate_base::launch::status(rustdoc) {
        Ok(ended) => std::process::exit(ended.code().unwrap_or(1)),
        Err(why) => why,
    }
}
