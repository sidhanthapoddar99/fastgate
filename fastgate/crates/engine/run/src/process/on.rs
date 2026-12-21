//! The launches of one launcher on one copy of the target's test database.

use super::{Ended, Launcher};
use crate::database::Copy;
use std::time::Duration;

/// One launcher's launches on one copy of the target's test database: each gets the copy's
/// variables and none of the target's that lead to another database.
#[derive(Clone, Copy)]
pub struct On<'c> {
    pub(super) launcher: &'c Launcher,
    pub(super) copy: Option<&'c Copy>,
}

impl<'c> On<'c> {
    /// The launcher the launches run under.
    pub fn launcher(&self) -> &'c Launcher {
        self.launcher
    }

    /// [`Launcher::run`] on the copy.
    pub fn run(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        let env = super::Binding::Test(extra_env, self.copy);
        self.launcher
            .run_lines(argv, env, cap, on_line, &mut |_| {})
    }

    /// [`Launcher::run_capturing`] on the copy.
    pub fn run_capturing(
        &self,
        argv: &[String],
        cap: Option<Duration>,
        out: &mut dyn FnMut(&str),
        err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.launcher.capture_lines(argv, self.copy, cap, out, err)
    }
}
