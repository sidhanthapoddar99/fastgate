//! A consumer's pass is bound to every needed prepare command and its declared input files.

use crate::commands::run::ordinary_cache::ambient_environment;
use fast_gate_cache::declared::{ToolSearch, search};
use fast_gate_config::{Loaded, Run, Step};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

pub(super) struct Inputs<'a> {
    pub recipes: Vec<(&'a str, &'a Step)>,
    pub paths: Vec<PathBuf>,
    pub tools: Vec<ToolSearch>,
    pub needs: Vec<&'a str>,
}

pub(super) fn inputs<'a>(
    loaded: &'a Loaded,
    parent: &'a Run,
    leaf: &'a Run,
) -> Result<Inputs<'a>, &'static str> {
    let mut proof = Inputs {
        recipes: Vec::new(),
        paths: Vec::new(),
        tools: Vec::new(),
        needs: Vec::new(),
    };
    let mut seen = BTreeSet::new();
    for name in parent.needs.iter().chain(&leaf.needs) {
        if seen.insert(name) {
            proof.push(loaded, name)?;
        }
    }
    Ok(proof)
}

impl<'a> Inputs<'a> {
    fn push(&mut self, loaded: &'a Loaded, name: &'a str) -> Result<(), &'static str> {
        let step = &loaded.config.steps[name];
        if step.inputs.is_empty() || !step.outputs.is_empty() {
            return Err("a needed prepare step has no reusable private-output input contract");
        }
        loaded
            .config
            .verify_step_paths(&loaded.root, step)
            .map_err(|_| "a needed prepare step's input locations changed")?;
        for input in &step.inputs {
            if Path::new(&input.glob).is_absolute() || input.glob.contains(['*', '?', '[', '{']) {
                return Err("a needed prepare step's inputs are not literal project files");
            }
            self.paths.push(loaded.root.join(&input.glob));
        }
        self.tools.push(ToolSearch {
            cwd: loaded.root.clone(),
            search: search(&environment(step)),
            programs: step
                .argv
                .first()
                .into_iter()
                .chain(step.wrap.first())
                .cloned()
                .collect(),
        });
        self.needs.push(name);
        self.recipes.push((name, step));
        Ok(())
    }
}

pub(super) fn environment(step: &Step) -> Vec<(OsString, OsString)> {
    let mut env: BTreeMap<OsString, OsString> = ambient_environment().collect();
    env.extend(
        step.env
            .iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
    env.into_iter().collect()
}
