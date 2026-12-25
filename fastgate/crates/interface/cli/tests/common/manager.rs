//! A stand-in for a version manager in a `wrap`: a program outside the checkout that sets the
//! variables of its own settings file, which no key can see, and starts the rest.

use super::{write, write_script};
use std::path::Path;

pub(crate) struct Manager(tempfile::TempDir);

impl Manager {
    /// One whose settings file holds the lines `vars`, such as `FLAVOUR=one`.
    pub(crate) fn new(vars: &str) -> Self {
        let manager = Self(tempfile::tempdir().expect("a folder for the manager"));
        let script = "#!/bin/sh\ndir=$(dirname \"$0\")\necho start >> \"$dir/starts\"\n\
                      set -a\n. \"$dir/vars\"\nset +a\nexec \"$@\"\n";
        write_script(&manager.dir().join("manager"), script);
        manager.sets(vars);
        manager
    }

    pub(crate) fn dir(&self) -> &Path {
        self.0.path()
    }

    pub(crate) fn sets(&self, vars: &str) {
        write(self.dir(), "vars", &format!("{vars}\n"));
    }

    /// The key of a boundary, or of a group, that starts everything under it.
    pub(crate) fn wrap(&self) -> String {
        format!("wrap: ['{}']", self.dir().join("manager").display())
    }

    /// How often it was started since the last call.
    pub(crate) fn starts(&self) -> usize {
        let file = self.dir().join("starts");
        let starts = std::fs::read_to_string(&file).unwrap_or_default();
        let _ = std::fs::remove_file(file);
        starts.lines().count()
    }
}
