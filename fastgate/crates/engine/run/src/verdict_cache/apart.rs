//! The steps that start in an environment other than their target's. A step's environment is the
//! one it inherits with its own `env` over it, never the target's own `env`, so a variable such as
//! `PATH`, `NODE_PATH` or `HOME` can lead the step elsewhere than the target. What such a step
//! starts, the modules it loads and the settings it reads are then found in its own environment.
//! What stands before a `wrap`, its first word, starts in another environment than what follows it.

use super::inside::{self, Inside, Launch, Says, Under};
use super::key::step_launch_sets;
use super::snapshot::Reader;
use fastgate_cache::{Unkeyable, declared};
use fastgate_workspace::config::Step;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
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
    /// The program it starts itself.
    pub(super) programs: Vec<String>,
}

/// The first word of a `wrap`, and where it starts.
pub(super) struct Before<'a> {
    pub(super) program: [String; 1],
    pub(super) cwd: &'a Path,
    /// The folder that its version managers are asked from.
    pub(super) asked: &'a Path,
    pub(super) launch: Launch,
    pub(super) search: OsString,
}

impl<'a> Before<'a> {
    pub(super) fn new(program: String, (cwd, asked): (&'a Path, &'a Path), launch: Launch) -> Self {
        let search = declared::search(&launch.effective);
        Self {
            program: [program],
            cwd,
            asked,
            launch,
            search,
        }
    }
}

/// The steps of a target that start elsewhere than the target.
#[derive(Default)]
pub(super) struct Steps<'a> {
    pub(super) apart: Vec<Apart>,
    /// What stands before each step under a `wrap`.
    pub(super) before: Vec<Before<'a>>,
    /// What the `wrap` of each step changes, by its name.
    pub(super) facts: Vec<(String, String)>,
}

impl<'a> Reader<'a> {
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
    /// comes with the program `stepped` says it starts. A version manager can choose by folder and
    /// a relative path means another folder, so a step in another folder is apart even with the
    /// same environment. A step under a `wrap` starts in the environment that the `wrap` makes.
    pub(super) fn apart(
        &self,
        steps: &[(&str, &Step)],
        (launched, same_place): (&BTreeMap<String, String>, bool),
        (stepped, asked): (&[Option<String>], &'a Path),
    ) -> Result<Steps<'a>, Unkeyable> {
        let mut found = Steps::default();
        for (index, (name, step)) in steps.iter().enumerate() {
            let mut env = self.step_environment(name, step).map_err(|why| {
                Unkeyable::new(format!(
                    "the environment of the step `{name}` cannot be read: {why}"
                ))
            })?;
            let own = env.iter().filter(|(name, _)| !step_launch_sets(name));
            let mut effective = own
                .map(|(name, value)| (name.into(), value.into()))
                .collect();
            if let Some(first) = step.wrap.first() {
                let outer = Launch {
                    effective,
                    env: (*env).clone(),
                };
                let inside = self.inside((&step.wrap, asked), &outer)?;
                let fact = inside.digest(self.answers.keys(), &self.loaded.root);
                let named = |digest| (format!("step.{name}: {}", inside::FACT), digest);
                found.facts.extend(fact.map(named));
                let inner = inside.launch(outer.clone());
                (effective, env) = (inner.effective, Arc::new(inner.env));
                let first = super::around::from_root(self.loaded, first);
                let place = (&*self.loaded.root, asked);
                found.before.push(Before::new(first, place, outer));
            }
            if same_place && !differs(&env, launched) {
                continue;
            }
            let search = declared::search(&effective);
            found.apart.push(Apart {
                index,
                name: (*name).to_owned(),
                env,
                effective,
                search,
                programs: stepped.get(index).cloned().flatten().into_iter().collect(),
            });
        }
        Ok(found)
    }

    /// What `wrap` changes for a start in the folder `asked` that starts as `launch` outside it.
    pub(super) fn inside(
        &self,
        (wrap, asked): (&[String], &Path),
        launch: &Launch,
    ) -> Result<Arc<Inside>, Unkeyable> {
        let steady = |name: &str| self.steady(name);
        let under = Under {
            wrap,
            says: Says::Itself,
            cwd: asked,
            launch,
            steady: &steady,
        };
        self.answers.inside(&under).map_err(Unkeyable::new)
    }

    /// Whether the project's language or its settings name the variable, so its value stays.
    pub(super) fn steady(&self, name: &str) -> bool {
        self.languages.inherited_env().any(|own| own == name)
            || self.loaded.config.pass_env.iter().any(|own| own == name)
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
