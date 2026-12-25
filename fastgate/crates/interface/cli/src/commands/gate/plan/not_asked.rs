//! Which checks a gate leaves out because they run only when somebody asks for them.

use super::{Inputs, Mode, Scope};
use crate::runview::Picked;
use crate::selection::opt_in;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Routes, Rung};
use std::path::Path;

impl Inputs {
    /// Those that the change reaches, or all in a gate of everything. A gate of named tests leaves
    /// nothing out.
    pub(in crate::commands::gate) fn not_asked(
        &self,
        mode: &Mode<'_>,
        tests: Option<&Picked>,
    ) -> Vec<String> {
        if matches!(mode, Mode::Test(names) if !names.is_empty()) {
            return Vec::new();
        }
        let run = tests.into_iter().flat_map(|tests| &tests.targets);
        let left = opt_in::by_name_alone(&self.loaded, run.map(String::as_str)).into_iter();
        let left = left.filter(|(_, target)| !mode.test_only() || target.rung == Rung::Test);
        let is_reached = |name: &String| match &self.scope {
            Scope::All { .. } => true,
            // The plan of the tests knows more than the config, but of tests alone.
            Scope::Changed(changed, _) => {
                tests.is_some_and(|tests| tests.asked.contains(name))
                    || is_led_to(&self.loaded, name, &changed.paths)
            }
        };
        let left = left.map(|(name, _)| name).filter(|name| is_reached(name));
        left.cloned().collect()
    }
}

/// Whether one of `paths` leads to the check `name` by the config, or is a file of the config that
/// the check comes from.
fn is_led_to(loaded: &Loaded, name: &str, paths: &[String]) -> bool {
    let is_its_config = |path: &String| {
        let path = Path::new(path);
        let users = || loaded.users_of(path);
        loaded.folder_declares(path).unwrap_or(true)
            && users().is_none_or(|users| users.contains(name))
    };
    let (routes, names) = (Routes::new(&loaded.compiled), loaded.config.run_as(name));
    let names = names.collect();
    let leads = |path: &String| routes.lead(path, &names).is_ok_and(|leads| leads);
    paths.iter().any(is_its_config) || paths.iter().any(leads)
}
