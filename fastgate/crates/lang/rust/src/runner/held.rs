//! Which whole builds a build folder holds, so that a run of a part of one can ask Cargo for all of
//! it. Cargo then compiles only what changed, with the features and the incremental state it has,
//! where a shorter package list would unify other features and compile the same crates a second
//! time.
//!
//! It is a hint for speed alone: Cargo still decides what is fresh. A record that is missing, or
//! that could not be written, only makes the run build its own packages alone. The records are
//! notes of the build folder in fastgate's home.

use super::{Planned, shared};
use crate::builds::notes::Builds;
use fastgate_run::contract::RunCtx;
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

impl<'b> Held<'b> {
    /// The record of `build_dir` of the Cargo call `words`, before its placement and its profile
    /// file are added to it. `None` when the run keeps no notes, or when the compiler, its
    /// wrappers or the profile cannot be read.
    pub(super) fn of(
        ctx: &RunCtx<'_>,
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
        let profile = match planned.profile_config {
            Some(file) => std::fs::read_to_string(file).ok()?,
            None => String::new(),
        };
        let extra_env = shared::incremental_env_pair(planned.incremental_env);
        let mut configured = ctx.run.env.clone();
        configured.extend(extra_env.iter().cloned());
        let mut variables = shared::process_variables(ctx, &extra_env);
        // Where programs are found differs between shells, and the compiler found is named above.
        variables.remove(std::ffi::OsStr::new("PATH"));
        let name = shared::key(
            &[&version, &wrappers, &profile]
                .map(|part| part.as_str())
                .join("\0"),
            (Path::new(""), Path::new("")),
            words,
            &ctx.run.wrap,
            &configured,
            &variables,
        );
        let checkout = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        Some(Self {
            builds,
            build_dir: build_dir.to_owned(),
            name,
            checkout: checkout.as_os_str().as_encoded_bytes().to_owned(),
        })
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
