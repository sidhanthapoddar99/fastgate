//! Which checks a run leaves out because they run only when somebody asks for them.

use super::{Inputs, Scope};
use crate::runview::Picked;
use crate::selection::{asked::Asked, opt_in, step::Step};
use fastgate_workspace::config::{Loaded, is_config_file};
use fastgate_workspace::select::Routes;
use std::path::Path;

impl Inputs {
    /// Those of the kinds and the boundaries it takes: the ones that the changes reach, or all.
    pub(in crate::commands::ladder) fn not_asked(
        &self,
        asked: &Asked,
        tests: Option<&Picked>,
    ) -> Vec<String> {
        let left: Vec<String> = match &asked.names {
            Some(names) => names.asked.clone(),
            None if asked.everything => Vec::new(),
            None => {
                let run = tests.into_iter().flat_map(|tests| &tests.targets);
                let left = opt_in::by_name_alone(&self.loaded, run.map(String::as_str));
                let takes = left.into_iter();
                let takes =
                    takes.filter(|(_, target)| asked.steps.contains(&Step::of(target.rung)));
                takes.map(|(name, _)| name.clone()).collect()
            }
        };
        let is_reached = |name: &String| match &self.scope {
            Scope::All { .. } => true,
            // The plan of the tests knows more than the config, but of tests alone.
            Scope::Changed(changed, _) => {
                tests.is_some_and(|tests| tests.asked.contains(name))
                    || is_led_to(&self.loaded, name, &changed.paths)
            }
        };
        left.into_iter().filter(is_reached).collect()
    }
}

/// Whether one of `paths` leads to the check `name` by the config, or is a file of the config that
/// the check comes from.
fn is_led_to(loaded: &Loaded, name: &str, paths: &[String]) -> bool {
    let is_its_config = |path: &String| {
        let path = Path::new(path);
        let users = || loaded.users_of(path);
        is_config_file(path) && users().is_none_or(|users| users.contains(name))
    };
    let (routes, names) = (Routes::new(&loaded.compiled), loaded.config.run_as(name));
    let names = names.collect();
    let leads = |path: &String| routes.lead(path, &names).is_ok_and(|leads| leads);
    paths.iter().any(is_its_config) || paths.iter().any(leads)
}
