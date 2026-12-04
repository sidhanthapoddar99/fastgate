//! Identity of the embedded Rust case-recording mode.

use super::{Source, ambient_facts, bytes, eligible, environment, error, normalized, roots};
use fastgate_config::{Nextest, Run, RunKind};
use fastgate_run::contract::RustCaseMode;
use fastgate_tree::{Digest, Facts, Recipe, Value, forbidden};
use fastgate_walk::Roots;
use std::{ffi::OsStr, path::PathBuf};

pub(in crate::commands::run::machine::jobs) struct Rust {
    pub recipe: Recipe,
    pub roots: Roots,
    pub cwd: PathBuf,
    pub mode: RustCaseMode,
    pub launch_facts: [u8; 32],
}

pub(in crate::commands::run::machine::jobs) fn prepare(
    source: &Source<'_, '_>,
    target: &str,
) -> Result<Rust, String> {
    let loaded = source.work.loaded;
    let mode = source.work.rust_case_mode;
    let run = eligible(source, target)?;
    let settings = embedded(run)?;
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    if forbidden(cwd) {
        return Err("the Rust target uses a private working directory".into());
    }
    let mut vars = environment::effective(&source.ambient, &run.env, false);
    for name in [
        "FG_CTL_RUST_WIDTH_PLAN",
        "FG_RUST_CASE_RECORDING",
        "FG_CTL_FENCE_COPIES",
    ] {
        vars.remove(OsStr::new(name));
    }
    let roots = roots(loaded, &vars)?;
    let adapter = match mode {
        RustCaseMode::TracedProducer => "embedded nextest 0.9.152 case certificate v2",
        RustCaseMode::RetiredExecutables => "embedded nextest 0.9.152 runtime case certificate v1",
    };
    let mut recipe = super::identity(
        target,
        run,
        adapter,
        settings.threads.map(|width| width.get()),
        None,
    )?;
    recipe
        .set(
            "working-directory",
            Value::Bytes(normalized(cwd.as_os_str(), &loaded.root)),
        )
        .map_err(error)?;
    recipe
        .set(
            "environment",
            environment::binding(&vars, &loaded.root, false),
        )
        .map_err(error)?;
    settings_binding(&mut recipe, settings, &loaded.root)?;
    // Cases can consult attributes such as their inherited resource limits without
    // opening a file. Both recipes bind the measured launch, even without a Cargo trace.
    let launch_facts = ambient_facts(&mut recipe)?;
    Ok(Rust {
        recipe,
        roots,
        cwd: cwd.to_owned(),
        mode,
        launch_facts,
    })
}

pub(in crate::commands::run::machine::jobs) fn embedded(run: &Run) -> Result<&Nextest, String> {
    let RunKind::Nextest(settings) = &run.kind else {
        return Err("the target is not an embedded Rust runner".into());
    };
    if !settings.embedded || !run.wrap.is_empty() {
        return Err("the selected Rust runner has no case filter certificate".into());
    }
    Ok(settings)
}

fn settings_binding(
    recipe: &mut Recipe,
    settings: &Nextest,
    checkout: &std::path::Path,
) -> Result<(), String> {
    let manifest = normalized(OsStr::new(&settings.build.manifest), checkout);
    recipe
        .set("rust-manifest", Value::Bytes(manifest))
        .map_err(error)?;
    recipe
        .set("rust-build", bytes(format!("{:?}", settings.build)))
        .map_err(error)?;
    recipe
        .set("nextest-selection", bytes(format!("{:?}", settings.filter)))
        .map_err(error)?;
    recipe
        .set(
            "nextest-ignored",
            bytes(format!("{:?}", settings.run_ignored)),
        )
        .map_err(error)?;
    Ok(())
}

/// A class recipe is private to this target and its exact question shape.
pub(in crate::commands::run::machine::jobs) fn class_weak(target: Digest, shape: Digest) -> Digest {
    const DOMAIN: &[u8] = b"fastgate-rust-case-shape-v1";
    let mut input = Vec::with_capacity(DOMAIN.len() + 64);
    input.extend_from_slice(DOMAIN);
    input.extend_from_slice(&target.0);
    input.extend_from_slice(&shape.0);
    Digest::of(&input)
}

/// This protocol has one set of non-file facts per certified Rust recipe.
pub(in crate::commands::run::machine::jobs) fn facts() -> Facts {
    Facts::new()
}
