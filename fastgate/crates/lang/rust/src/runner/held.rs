//! Which whole builds a build folder holds, so that a run of a part of one can ask Cargo for all of
//! it. Cargo then compiles only what changed, with the features and the incremental state it has,
//! where a shorter package list would unify other features and compile the same crates a second
//! time.
//!
//! It is a hint for speed alone: Cargo still decides what is fresh. A record that is missing, or
//! that could not be written, only makes the run build its own packages alone. The records are
//! notes of the build folder in fastgate's home.

use super::{Planned, group, shared};
use crate::builds::notes::Builds;
use crate::metadata::runner::Metadata;
use fastgate_run::contract::RunCtx;
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RustBuild, RustGroup};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The kind of the build folder's notes that holds one note for each whole build in it.
const KIND: &str = "held";

/// The record of one build. Its name stands for the command, the variables, the profile and the
/// compiler, and its text is the folder of the checkout that built last: checkouts can take turns
/// on one build folder, and each writes its own crates over those of the one before.
pub(super) struct Held<'b> {
    builds: &'b Builds<'b>,
    build_dir: PathBuf,
    name: String,
    checkout: Vec<u8>,
}

struct HeldCall<'a> {
    words: &'a [String],
    wrap: &'a [String],
    run_env: &'a BTreeMap<String, String>,
    extra_env: &'a [(String, String)],
    variables: &'a BTreeMap<OsString, OsString>,
}

impl<'b> Held<'b> {
    /// The record of `build_dir` of the Cargo call `words`, before its placement and its profile
    /// file are added to it. `None` when the run keeps no notes, or when the compiler or its
    /// wrappers cannot be read.
    pub(super) fn of(
        ctx: &RunCtx<'_>,
        settings: &RustBuild,
        words: &[String],
        planned: &Planned<'b>,
        build_dir: &Path,
    ) -> Option<Self> {
        let builds = planned.builds?;
        let compiler = match planned.compiler.get() {
            Some(known) => known.clone(),
            None => shared::resolve_compiler(ctx),
        };
        let version = compiler.version.clone()?;
        let wrappers = compiler.wrappers.clone()?;
        let _ = planned.compiler.set(compiler.clone());
        let extra_env = shared::incremental_env_pair(planned.incremental_env);
        let mut variables = shared::process_variables(ctx, &extra_env);
        variables.remove(OsStr::new("PATH"));
        let call = HeldCall {
            words,
            wrap: &ctx.run.wrap,
            run_env: &ctx.run.env,
            extra_env: &extra_env,
            variables: &variables,
        };
        Some(Self::make(
            builds,
            build_dir,
            ctx.run.cwd.as_deref().unwrap_or(ctx.root),
            (&version, &wrappers, &profile_key(settings)),
            &call,
        ))
    }

    fn make(
        builds: &'b Builds<'b>,
        build_dir: &Path,
        checkout: &Path,
        (version, wrappers, profile): (&str, &str, &str),
        call: &HeldCall<'_>,
    ) -> Self {
        let mut configured = call.run_env.clone();
        configured.extend(call.extra_env.iter().cloned());
        let name = shared::key(
            &[version, wrappers, profile].join("\0"),
            (Path::new(""), Path::new("")),
            call.words,
            call.wrap,
            &configured,
            call.variables,
        );
        Self {
            builds,
            build_dir: build_dir.to_owned(),
            name,
            checkout: checkout.as_os_str().as_encoded_bytes().to_owned(),
        }
    }

    pub(super) fn is_there(&self) -> bool {
        let notes = self.builds.found(&self.build_dir);
        let record = notes.and_then(|notes| notes.read(KIND, &self.name));
        record.is_some_and(|checkout| checkout == self.checkout)
    }

    /// Records the build, once Cargo finished it.
    pub(super) fn keep(&self) {
        if let Some(notes) = self.builds.made(&self.build_dir)
            && notes.read(KIND, &self.name).as_ref() != Some(&self.checkout)
        {
            notes.keep(KIND, &self.name, &self.checkout);
        }
    }

    /// The files that say that the folder holds this build, each with the digest of its content then.
    /// The target of the run that made the build may be about to write them.
    pub(super) fn signs(&self) -> Vec<(PathBuf, [u8; 32])> {
        let notes = self.builds.made(&self.build_dir);
        let signs = notes.map(|notes| notes.signs(KIND, &self.name, &self.checkout));
        signs.unwrap_or_default()
    }

    /// Forgets the build, because another part of it does not compile now: until it builds again, a
    /// run of one part is quicker alone.
    pub(super) fn forget(&self) {
        if let Some(notes) = self.builds.found(&self.build_dir) {
            notes.forget(KIND, &self.name);
        }
    }
}

/// Whether the build folder for `run` already holds `group`'s build, asked once via `builds`.
/// `None` when the run's build folder placement is not settled yet.
#[allow(clippy::too_many_arguments)]
pub(crate) fn group_is_held(
    builds: &Builds<'_>,
    root: &Path,
    run: &Run,
    (build, group): (&RustBuild, &RustGroup),
    (metadata, rustc): (&Metadata, &str),
    env: &BTreeMap<String, String>,
    placement: Option<&Placement>,
) -> Option<bool> {
    let placement = placement?;
    let Some(call) = group::for_build(metadata, build, group) else {
        return Some(false);
    };
    let placed = crate::builds::placement(root, run, placement, &|dir| {
        dir.is_dir().then_some(()).ok_or_else(String::new)
    });
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let (_, build_dir) = crate::stale_guard::output_dirs_for(cwd, Some(&placed), build, metadata);
    if builds.found(&build_dir).is_none() {
        return Some(false);
    }
    let words = group::command(build, &call);
    let run_extra: Vec<(String, String)> = run
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let compiler = crate::toolchain::resolve_cargo_compiler(
        cwd,
        |name| env.get(name).map(OsString::from),
        &run_extra,
        Some(rustc),
    );
    let (Some(version), Some(wrappers)) = (compiler.version, compiler.wrappers) else {
        return Some(false);
    };
    let inc = incremental_env(build, run.env.contains_key("CARGO_INCREMENTAL"));
    let extra_env = shared::incremental_env_pair(inc);
    let mut variables = shared::cargo_variables(std::env::vars_os(), |name| {
        extra_env
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .or_else(|| run.env.get(name).map(String::as_str))
    });
    variables.remove(OsStr::new("PATH"));
    let call = HeldCall {
        words: &words,
        wrap: &run.wrap,
        run_env: &run.env,
        extra_env: &extra_env,
        variables: &variables,
    };
    let held = Held::make(
        builds,
        &build_dir,
        cwd,
        (&version, &wrappers, &profile_key(build)),
        &call,
    );
    Some(held.is_there())
}

fn profile_key(build: &RustBuild) -> String {
    if build.profile.is_some() || build.settings.profile.is_empty() {
        return String::new();
    }
    serde_json::to_string(&build.settings.profile).unwrap_or_default()
}

fn incremental_env(build: &RustBuild, configured: bool) -> Option<&'static str> {
    if build.profile.is_some() || configured {
        return None;
    }
    build
        .settings
        .profile
        .incremental
        .map(|on| if on { "1" } else { "0" })
}
