//! What a command does on its way into a config, such as its restart with the variables that the
//! checks get.

use crate::config::Config;
use crate::config::form::keys::words::Text;
use crate::config::form::lower::kept_names;
use crate::config::form::typed::Form;
use crate::config::session_environment::{can_pass, can_strip};
use fastgate_diag::Diagnostic;
use std::path::Path;

/// The variables of the shell that a project's files name.
#[derive(Debug, Default)]
pub struct Named {
    pub keep: Vec<String>,
    pub remove: Vec<String>,
    pub remove_path: Vec<String>,
}

/// The steps on the way into a config. A fault of one ends the load.
#[derive(Clone, Copy)]
pub struct Enter {
    /// Called when the files are read and nothing is made of them yet. Nearly every shell has a
    /// variable that the checks don't get, so what the process makes before its restart is lost.
    pub early: fn(&Path, &Named) -> Result<(), Vec<Diagnostic>>,
    /// Called with the config, before the load ends.
    pub whole: fn(&Path, &Config) -> Result<(), Vec<Diagnostic>>,
}

impl Enter {
    /// For a command that takes the config as it is.
    pub const NOTHING: Self = Self {
        early: |_, _| Ok(()),
        whole: |_, _| Ok(()),
    };

    /// A name that no config may have waits for the whole load, which says what is wrong with it.
    pub(super) fn early(&self, root: &Path, form: &Form) -> Result<(), Vec<Diagnostic>> {
        for folder in &form.project.value.checks.path.remove {
            if !absolute_folder(&folder.value) {
                let code = &fastgate_diag::codes::config::BAD_VALUE;
                return Err(vec![folder.diagnostic(code, "use an absolute folder name")]);
            }
        }
        let named = Named {
            keep: texts(&kept_names(form)),
            remove: texts(&form.project.value.checks.variables.remove),
            remove_path: texts(&form.project.value.checks.path.remove),
        };
        let boundary_remove = form
            .boundaries
            .values()
            .flat_map(|at| &at.value.variables.remove);
        let right = named.keep.iter().all(|name| can_pass(name))
            && named.remove.iter().all(|name| can_strip(name))
            && boundary_remove
                .into_iter()
                .all(|name| can_strip(&name.value));
        match right {
            true => (self.early)(root, &named),
            false => Ok(()),
        }
    }
}

fn texts(names: &[Text]) -> Vec<String> {
    names.iter().map(|name| name.value.clone()).collect()
}

/// One project config can name folders for both Unix and Windows.
fn absolute_folder(name: &str) -> bool {
    if name.contains('\0') {
        return false;
    }
    if name.starts_with('/')
        || matches!(name.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
    {
        return true;
    }
    let Some(unc) = name.strip_prefix(r"\\") else {
        return false;
    };
    let mut parts = unc.split(['/', '\\']);
    // A UNC folder needs both a server and a share.
    (0..2).all(|_| parts.next().is_some_and(|part| !part.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::absolute_folder;

    #[test]
    fn search_folders_must_be_absolute_on_at_least_one_system() {
        for folder in ["/opt/bin", "C:/bin", r"d:\Bin", r"\\host\share\bin"] {
            assert!(absolute_folder(folder), "{folder:?}");
        }
        for folder in ["", "tools", "D:bin", r"\tools", r"\\host", "/a\0b"] {
            assert!(!absolute_folder(folder), "{folder:?}");
        }
    }
}
