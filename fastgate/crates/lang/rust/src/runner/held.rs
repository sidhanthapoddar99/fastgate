//! Which whole builds a build folder holds, so that a run of a part of one can ask Cargo for all of
//! it. Cargo then compiles only what changed, with the features and the incremental state it has,
//! where a shorter package list would unify other features and compile the same crates a second
//! time.
//!
//! It is a hint for speed alone: Cargo still decides what is fresh. A record that is missing, or
//! that could not be written, only makes the run build its own packages alone.

use super::{Planned, shared};
use fastgate_run::contract::RunCtx;
use std::path::{Path, PathBuf};

/// The folder in Cargo's build folder that holds one file for each whole build in it.
const FOLDER: &str = ".fastgate-held";

/// The record of one build. Its name stands for the command, the variables, the profile and the
/// compiler, and its text is the folder of the checkout that built last: checkouts can take turns
/// on one build folder, and each writes its own crates over those of the one before.
pub(super) struct Held {
    file: PathBuf,
    checkout: Vec<u8>,
}

impl Held {
    /// The record in `build_dir` of the Cargo call `words`, before its placement and its profile
    /// file are added to it. `None` when the compiler, its wrappers or the profile cannot be read.
    pub(super) fn of(
        ctx: &RunCtx<'_>,
        words: &[String],
        planned: &Planned<'_>,
        build_dir: &Path,
    ) -> Option<Self> {
        let compiler = match planned.compiler.get() {
            Some(known) => known.clone(),
            None => shared::resolve_compiler(ctx, false),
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
            Path::new(""),
            words,
            &ctx.run.wrap,
            &configured,
            &variables,
        );
        let checkout = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        Some(Self {
            file: build_dir.join(FOLDER).join(name),
            checkout: checkout.as_os_str().as_encoded_bytes().to_owned(),
        })
    }

    pub(super) fn is_there(&self) -> bool {
        std::fs::read(&self.file).is_ok_and(|checkout| checkout == self.checkout)
    }

    /// Records the build, once Cargo finished it.
    pub(super) fn keep(&self) {
        let made = self.file.parent().is_some_and(|folder| {
            let mut private = fastgate_base::fs::atomic::private_dir_builder();
            private.recursive(true).create(folder).is_ok()
        });
        if made && !self.is_there() {
            let _ = fastgate_base::fs::atomic::write_unflushed(&self.file, &self.checkout);
        }
    }

    /// Forgets the build, because another part of it does not compile now: until it builds again, a
    /// run of one part is quicker alone.
    pub(super) fn forget(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}
