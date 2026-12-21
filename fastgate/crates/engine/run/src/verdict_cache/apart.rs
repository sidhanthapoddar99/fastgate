//! The steps that start in an environment other than their target's. A step's environment is the
//! one it inherits with its own `env` over it, never the target's own `env`, so a variable such as
//! `PATH`, `NODE_PATH` or `HOME` can lead the step elsewhere than the target. What such a step
//! starts, the modules it loads and the settings it reads are then found in its own environment.

use super::key::step_launch_sets;
use super::snapshot::Reader;
use fastgate_cache::{Unkeyable, declared};
use fastgate_workspace::config::Step;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::{Arc, PoisonError};

/// A step that starts in an environment other than its target's, with that environment.
pub(super) struct Apart {
    /// Its place among the target's steps.
    pub(super) index: usize,
    pub(super) name: String,
    pub(super) env: Arc<BTreeMap<String, String>>,
    /// `env` as tools are asked in it, without the names the step's launch sets itself.
    pub(super) effective: Vec<(OsString, OsString)>,
    pub(super) search: OsString,
    /// The programs it starts itself.
    pub(super) programs: Vec<String>,
}

impl Reader<'_> {
    /// The environment the step `name` starts with, read once per run, or why it cannot be read.
    pub(super) fn step_environment(
        &self,
        name: &str,
        step: &Step,
    ) -> Result<Arc<BTreeMap<String, String>>, String> {
        let mut read = self
            .step_environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        read.entry(name.to_owned())
            .or_insert_with(|| {
                let (config, root) = (&self.loaded.config, &self.loaded.root);
                crate::session::inherited((config, self.languages), root, &step.env).map(Arc::new)
            })
            .clone()
    }

    /// The `steps` that start in another context than their target: in another folder, unless
    /// `same_place` says the target starts at the project root too, or with an environment that
    /// differs from `launched`, the target's, on a name the step's launch does not set itself. Each
    /// comes with the programs `stepped` says it starts. A version manager can choose by folder and
    /// a relative path means another folder, so a step in another folder is apart even with the
    /// same environment.
    pub(super) fn apart(
        &self,
        steps: &[(&str, &Step)],
        (launched, same_place): (&BTreeMap<String, String>, bool),
        stepped: &[Vec<String>],
    ) -> Result<Vec<Apart>, Unkeyable> {
        let mut apart = Vec::new();
        for (index, (name, step)) in steps.iter().enumerate() {
            let env = self.step_environment(name, step).map_err(|why| {
                Unkeyable::new(format!(
                    "the environment of the step `{name}` cannot be read: {why}"
                ))
            })?;
            if same_place && !differs(&env, launched) {
                continue;
            }
            let effective: Vec<(OsString, OsString)> = env
                .iter()
                .filter(|(name, _)| !step_launch_sets(name))
                .map(|(name, value)| (name.into(), value.into()))
                .collect();
            let search = declared::search(&effective);
            apart.push(Apart {
                index,
                name: (*name).to_owned(),
                env,
                effective,
                search,
                programs: stepped.get(index).cloned().unwrap_or_default(),
            });
        }
        Ok(apart)
    }
}

/// Whether a step that starts with `step` sees a value other than the target's `target` for a name
/// its launch does not set itself.
fn differs(step: &BTreeMap<String, String>, target: &BTreeMap<String, String>) -> bool {
    let mut names = step.keys().chain(target.keys());
    names.any(|name| !step_launch_sets(name) && step.get(name) != target.get(name))
}

#[cfg(test)]
mod tests {
    use super::differs;
    use std::collections::BTreeMap;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_step_is_apart_only_for_a_name_its_launch_does_not_set() {
        let target = env(&[("PATH", "/b"), ("TMPDIR", "/run/t"), ("HOME", "/h")]);
        let same = env(&[("PATH", "/b"), ("TMPDIR", "/other"), ("HOME", "/h")]);
        assert!(!differs(&same, &target), "the launch sets TMPDIR itself");
        let path = env(&[("PATH", "/a"), ("HOME", "/h")]);
        assert!(differs(&path, &target));
        let missing = env(&[("PATH", "/b")]);
        assert!(
            differs(&missing, &target),
            "an absent name differs from a set one"
        );
    }
}
