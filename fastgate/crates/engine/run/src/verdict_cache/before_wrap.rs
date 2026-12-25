//! What stands before a `wrap`: its first word starts in another environment than what follows it.

use super::Unkeyable;
use super::inside::{Inside, Launch, Says, Under};
use super::snapshot::Reader;
use fastgate_cache::declared;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

/// The first word of a `wrap`, and where it starts.
pub(super) struct Before<'a> {
    pub(super) program: [String; 1],
    pub(super) cwd: &'a Path,
    pub(super) launch: Launch,
    pub(super) search: OsString,
}

impl<'a> Before<'a> {
    pub(super) fn new(program: String, cwd: &'a Path, launch: Launch) -> Self {
        let search = declared::search(&launch.effective);
        Self {
            program: [program],
            cwd,
            launch,
            search,
        }
    }
}

impl Reader<'_> {
    /// What `wrap` changes for a start in the folder `cwd` that starts as `launch` outside it.
    pub(super) fn inside(
        &self,
        (wrap, cwd): (&[String], &Path),
        launch: &Launch,
        pass_env: &[String],
    ) -> Result<Arc<Inside>, Unkeyable> {
        let steady = |name: &str| self.steady(pass_env, name);
        let under = Under {
            wrap,
            says: Says::Itself,
            cwd,
            launch,
            steady: &steady,
        };
        self.answers.inside(&under).map_err(Unkeyable::new)
    }

    /// Whether the project's language or the target's settings name the variable, so its value stays.
    pub(super) fn steady(&self, pass_env: &[String], name: &str) -> bool {
        self.languages.inherited_env().any(|own| own == name)
            || pass_env.iter().any(|own| own == name)
    }
}
