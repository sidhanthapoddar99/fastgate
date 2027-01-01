//! What a result says of a Rust other than the one the project pins: the shell's, which the pinned
//! one replaced, one that still built the tests, or one that did not say what it is.

use fastgate_diag::{Diagnostic, codes::run::OTHER_COMPILER};
use fastgate_lang_rust::pinned::{
    Aside, VARIABLE, can_differ, is_named, named_in, project_chooses,
};
use fastgate_lang_rust::toolchain::{self, Answer};
use fastgate_run::verdict_cache::Answered;
use fastgate_workspace::config::{Loaded, Run, RunKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(in crate::commands) struct Said {
    pub(in crate::commands) warning: Diagnostic,
    /// The words for a verdict line.
    pub(in crate::commands) words: String,
}

/// What to say of the Rust that `targets` build with. A target whose compiler the project's own
/// config chooses has nothing to say.
pub(in crate::commands) fn find(
    loaded: &Loaded,
    targets: &[String],
    answered: &Answered,
) -> Vec<Said> {
    let config = &loaded.config;
    // A target of `parts` starts nothing itself.
    let leaves = super::machine::selected_leaves(config, targets);
    let runs = leaves.filter_map(|(name, _)| {
        let run = &config.runs[name];
        (starts_cargo(run) && !project_chooses(config, run)).then_some((name, run))
    });
    let (wrapped, runs): (Vec<_>, Vec<_>) = runs.partition(|(_, run)| !run.wrap.is_empty());
    if wrapped.is_empty() && runs.is_empty() {
        return Vec::new();
    }
    let pinned = crate::commands::gate::pinned_rust(|| None);
    let aside = pinned.and_then(|pinned| pinned.aside.as_ref());
    let (mut asked, mut judged) = (BTreeMap::new(), BTreeMap::new());
    let mut found = BTreeMap::<(String, String), Vec<&str>>::new();
    let mut named = BTreeMap::<(String, String), Vec<&str>>::new();
    let mut unknown = BTreeMap::<(String, &str), Vec<&str>>::new();
    for (name, run) in wrapped {
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let pin = toolchain::pin(cwd).filter(|channel| toolchain::names_a_release(channel));
        let Some(pin) = pin else { continue };
        // The key's compiler was asked without the wrapper, so it is the shell's.
        let shells = answered.compilers.get(name);
        let other = |said: &String| toolchain::off_pin(cwd, said).is_some();
        match named_in(&run.wrap) {
            Some(chosen) if is_named(&pin, chosen) => {}
            Some(chosen) => {
                let targets = named.entry((pin, chosen.to_owned())).or_default();
                targets.push(name);
            }
            None if aside.is_some() || shells.is_some_and(other) => {
                unknown.entry((pin, WRAPPED)).or_default().push(name);
            }
            // A wrapper such as `mise exec --` mostly gives the pinned release, and asking it would
            // start one more program in every run.
            None => {}
        }
    }
    let aside = aside.filter(|_| !runs.is_empty());
    let runs = if aside.is_some() { Vec::new() } else { runs };
    for (name, run) in runs {
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let said = match answered.compilers.get(name) {
            Some(said) => said,
            None if can_differ(pinned, cwd, run) => match ask(&mut asked, cwd, run) {
                Answer::Version(said) => said,
                Answer::Unknown => {
                    let pinned = toolchain::pin(cwd).unwrap_or_default();
                    unknown.entry((pinned, SILENT)).or_default().push(name);
                    continue;
                }
                // The run stops on a toolchain that is not installed.
                Answer::Nothing => continue,
            },
            None => continue,
        };
        let judged = judged.entry((cwd, said.to_owned()));
        if let Some(pair) = judged.or_insert_with(|| toolchain::off_pin(cwd, said)) {
            found.entry(pair.clone()).or_default().push(name);
        }
    }
    let shells = aside.map(replaced).into_iter();
    let others = found.iter().map(kept).chain(named.iter().map(wrapped_in));
    let unknown = unknown.iter().map(not_known);
    shells.chain(others).chain(unknown).collect()
}

fn starts_cargo(run: &Run) -> bool {
    match &run.kind {
        RunKind::Rust(_) => true,
        RunKind::Command { argv, .. } => argv.first().is_some_and(|program| program == "cargo"),
        _ => false,
    }
}

type Asked<'a> = BTreeMap<(PathBuf, &'a BTreeMap<String, String>), Answer>;

/// What the compiler of `run`, which no `wrap` starts, says, asked once for each folder and set of
/// variables.
fn ask<'m, 'a>(asked: &'m mut Asked<'a>, cwd: &Path, run: &'a Run) -> &'m Answer {
    let said = asked.entry((cwd.to_owned(), &run.env));
    said.or_insert_with(|| toolchain::ask_compiler(cwd, &run.env))
}

/// The pinned Rust ran in place of the shell's.
fn replaced(aside: &Aside) -> Said {
    let Aside {
        pinned,
        used,
        chose,
        named,
    } = aside;
    let name = named.as_ref().unwrap_or(used);
    let warning = Diagnostic::warning(
        &OTHER_COMPILER,
        format!(
            "Rust {pinned}, which the project's rust-toolchain.toml pins, ran in place of {used}, \
             which {chose} chose. To test with {used} on purpose, write `env: {{ {VARIABLE}: \
             \"{name}\" }}` in the boundary's file"
        ),
    )
    .about("the Rust that this shell chose");
    Said {
        warning,
        words: format!("pinned Rust {pinned}, not {used}"),
    }
}

/// The names of `targets`, for a message.
fn names(targets: &[&str]) -> String {
    let named: Vec<_> = targets.iter().map(|name| format!("`{name}`")).collect();
    named.join(", ")
}

/// The `wrap` of `targets` names another Rust in its own words.
fn wrapped_in(((pinned, chosen), targets): (&(String, String), &Vec<&str>)) -> Said {
    let warning = Diagnostic::warning(
        &OTHER_COMPILER,
        format!(
            "the `wrap` of {} names Rust {chosen}, and the project's rust-toolchain.toml pins \
             {pinned}. This result says nothing about {pinned}. To test with {chosen} on purpose, \
             write `env: {{ {VARIABLE}: \"{chosen}\" }}` in the boundary's file",
            names(targets)
        ),
    )
    .about(targets.join(", "));
    Said {
        warning,
        words: format!("Rust {chosen}, not the pinned {pinned}"),
    }
}

/// Why it is not known which Rust builds a target.
const SILENT: &str =
    "`rustc -vV` failed or gave no answer in time, as a version manager's shim can";
const WRAPPED: &str = "its `wrap` can choose one, and this shell chose another than the pinned one";

/// Nobody can say which Rust builds `targets`.
fn not_known(((pinned, why), targets): (&(String, &str), &Vec<&str>)) -> Said {
    let warning = Diagnostic::warning(
        &OTHER_COMPILER,
        format!(
            "it is not known which Rust builds {}, because {why}. The project's \
             rust-toolchain.toml pins {pinned}, and this result can stand for another release",
            names(targets)
        ),
    )
    .about(targets.join(", "));
    Said {
        warning,
        words: format!("unknown Rust, {pinned} is pinned"),
    }
}

/// Another Rust built `targets`, because the pinned one could not take its place.
fn kept(((pinned, used), targets): (&(String, String), &Vec<&str>)) -> Said {
    let set = |name: &&&str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let chose = match ["RUSTC", "CARGO_BUILD_RUSTC", VARIABLE].iter().find(set) {
        Some(name) => {
            let value = std::env::var_os(name).unwrap_or_default();
            format!("`{name}={}` in this shell chose it", value.display())
        }
        None => "a Cargo config, a `rustup override` or a version manager chose it".to_owned(),
    };
    let warning = Diagnostic::warning(
        &OTHER_COMPILER,
        format!(
            "{} built with Rust {used}, and the project's rust-toolchain.toml pins {pinned}: \
             {chose}. This result says nothing about {pinned}, which Clippy and rustfmt use",
            names(targets)
        ),
    )
    .about(targets.join(", "));
    Said {
        warning,
        words: format!("Rust {used}, not the pinned {pinned}"),
    }
}
