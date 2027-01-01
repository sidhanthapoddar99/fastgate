//! What `check` tells the author of a service about files that nobody listed.

use super::Inputs;
use crate::verdict_cache::reach::resource_scripts;
use fastgate_base::{fs::inspect, path::slashes};
use fastgate_diag::{Diagnostic, Location, codes::config::RESOURCE_INPUT};
use fastgate_workspace::config::{Loaded, keys::resource::SCRIPTS};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

impl Inputs {
    /// What `check` says of a service without `reads` beside its scripts. `plain`: it runs none.
    fn unseen(&self, name: &str, plain: bool) -> Option<Diagnostic> {
        let (at, why) = match (&self.whole, self.first.as_ref().filter(|_| plain)) {
            (Some(at), _) => (
                at,
                "gives a command the whole project, which counts for no check",
            ),
            (None, Some(at)) => (at, "runs commands, and fastgate can't see what they open"),
            (None, None) => return None,
        };
        let why = format!(
            "the service `{name}` {why}. List the files that matter in its `reads`; `reads: []` \
             says that nothing does beside the files and folders that its commands name"
        );
        let warning = Diagnostic::warning(&RESOURCE_INPUT, why).at(at.clone());
        Some(warning.about(format!("service {name}")))
    }
}

// Only check needs script diagnostics. Keep file inspection off the
// selection and pass lookup paths.
#[derive(Default)]
pub(super) struct Scripts(BTreeMap<PathBuf, Location>);

impl Scripts {
    pub(super) fn add(&mut self, root: &Path, call: &[String], at: &Location) {
        for word in resource_scripts(call).unwrap_or_default() {
            if let Some(name) = fastgate_base::path::project_path(root, word) {
                self.record(root, Path::new(&name), at, false);
            }
        }
        let Some(command) = call.first() else { return };
        if let Some(path) = crate::resource_command::inherited_search()
            && let Some(exe) = crate::resource_command::executable(root, path.as_ref(), command)
            && let Some(file) = exe
                .to_str()
                .and_then(|s| fastgate_base::path::project_path(root, s))
        {
            self.record(root, Path::new(&file), at, true);
        }
    }

    fn record(&mut self, root: &Path, file: &Path, at: &Location, direct: bool) {
        use std::io::Read;
        if file.starts_with(SCRIPTS)
            || fastgate_base::forbidden(file)
            || self.0.contains_key(file)
            || !matches!(inspect::regular(root, file), Ok(true))
        {
            return;
        }
        if direct {
            let Ok(Some(mut input)) = fastgate_base::fs::regular::open(&root.join(file)) else {
                return;
            };
            let mut prefix = [0; 2];
            if input.read_exact(&mut prefix).is_err() || prefix != *b"#!" {
                return;
            }
        }
        self.0.insert(file.to_owned(), at.clone());
    }
}

pub fn check_resource_inputs(loaded: &Loaded) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    for (name, resource) in &loaded.project.resource {
        if resource.value.says_reads() {
            continue;
        }
        let mut scripts = Scripts::default();
        let inputs = Inputs::read(&loaded.root, &resource.value, Some(&mut scripts));
        warnings.extend(inputs.unseen(name, scripts.0.is_empty()));
        for (file, at) in scripts.0 {
            let Some(label) = slashes(&file) else {
                continue;
            };
            let why = format!(
                "the service `{name}` runs the script `{label}`, and fastgate can't see what the script opens. List that in the service's `reads`"
            );
            let warning = Diagnostic::warning(&RESOURCE_INPUT, why).at(at);
            warnings.push(warning.about(format!("service {name}, {label}")));
        }
    }
    warnings
}
