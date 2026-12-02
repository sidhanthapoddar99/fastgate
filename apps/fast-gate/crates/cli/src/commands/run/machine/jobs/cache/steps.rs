//! A consumer's pass is bound to every needed prepare command and its declared input files.

use fast_gate_config::{Loaded, Run, Step};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(super) struct Inputs<'a> {
    pub recipes: Vec<(&'a str, &'a Step)>,
    pub paths: Vec<PathBuf>,
    pub programs: Vec<String>,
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
        programs: Vec::new(),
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
        if step.inputs.is_empty() || !step.outputs.is_empty() || step.env.contains_key("PATH") {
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
        let tools = step.argv.first().into_iter().chain(step.wrap.first());
        for tool in tools {
            let tool = if tool.contains('/') {
                loaded
                    .root
                    .join(tool)
                    .to_str()
                    .ok_or("a prepare tool path is not UTF-8")?
                    .to_owned()
            } else {
                tool.clone()
            };
            self.programs.push(tool);
        }
        self.needs.push(name);
        self.recipes.push((name, step));
        Ok(())
    }
}
