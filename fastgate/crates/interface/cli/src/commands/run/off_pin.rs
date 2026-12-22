//! Which Rust targets build with another compiler than the project's toolchain file pins.

use fastgate_diag::{Diagnostic, codes::run::OTHER_COMPILER};
use fastgate_lang_rust::toolchain;
use fastgate_run::verdict_cache::Answered;
use fastgate_workspace::config::{Loaded, Run, RunKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The targets that one compiler builds in place of the one the project pins.
pub(in crate::commands) struct OffPin {
    pinned: String,
    used: String,
    targets: Vec<String>,
}

/// One entry for each pair of a pinned release and the release that builds instead, over the Rust
/// targets among `targets`. The compiler's own words come from the look at stored passes, and a
/// compiler that no key asked is asked here.
pub(in crate::commands) fn find(
    loaded: &Loaded,
    targets: &[String],
    answered: &Answered,
) -> Vec<OffPin> {
    let mut asked = BTreeMap::new();
    let mut found = BTreeMap::<(String, String), Vec<String>>::new();
    let runs = targets.iter().filter_map(|name| {
        let run = loaded.config.runs.get(name)?;
        matches!(run.kind, RunKind::Rust(_)).then_some((name, run))
    });
    for (name, run) in runs {
        let cwd = run.cwd.clone().unwrap_or_else(|| loaded.root.clone());
        let compiler = match answered.compilers.get(name) {
            Some(said) => Some(said.as_str()),
            None => ask(&mut asked, &cwd, run),
        };
        if let Some(pair) = compiler.and_then(|said| toolchain::off_pin(&cwd, said)) {
            found.entry(pair).or_default().push(name.clone());
        }
    }
    let one = |((pinned, used), targets)| OffPin {
        pinned,
        used,
        targets,
    };
    found.into_iter().map(one).collect()
}

type Asked<'a> = BTreeMap<(PathBuf, &'a BTreeMap<String, String>), Option<String>>;

/// What the compiler of `run` says, asked once for each folder and set of variables. A `wrap` can
/// choose any compiler, and only the target's own start runs it.
fn ask<'m, 'a>(asked: &'m mut Asked<'a>, cwd: &Path, run: &'a Run) -> Option<&'m str> {
    if !run.wrap.is_empty() {
        return None;
    }
    let said = asked.entry((cwd.to_owned(), &run.env));
    said.or_insert_with(|| toolchain::compiler(cwd, &run.env))
        .as_deref()
}

impl OffPin {
    pub(in crate::commands) fn warning(&self) -> Diagnostic {
        let Self {
            pinned,
            used,
            targets,
        } = self;
        let named: Vec<_> = targets.iter().map(|name| format!("`{name}`")).collect();
        let chose = match std::env::var("RUSTUP_TOOLCHAIN") {
            Ok(name) if !name.is_empty() => format!("`RUSTUP_TOOLCHAIN={name}` in this shell"),
            _ => "an override of rustup's or a version manager such as mise".to_owned(),
        };
        Diagnostic::warning(
            &OTHER_COMPILER,
            format!(
                "{} built with Rust {used}, and the project's rust-toolchain.toml pins {pinned}: \
                 {chose} chose it. This result says nothing about {pinned}, which Clippy and \
                 rustfmt use",
                named.join(", ")
            ),
        )
    }

    /// The words for a verdict line.
    pub(in crate::commands) fn words(&self) -> String {
        format!("Rust {}, not the pinned {}", self.used, self.pinned)
    }
}
