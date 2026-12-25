//! What the run graph does on the machine of a sample.

use super::Sample;
use std::fs;

/// The start of the rule in the home file, and in the one that only an old config reads.
const RULE: &str = "run-graph: ";
const OLD_RULE: &str = "\n[cache]\nrun-graph = ";

impl Sample {
    /// Lets the run graph decide, and not the kept passes.
    pub(crate) fn lets_the_graph_decide(&self) {
        self.run_graph("decide");
    }

    /// Sets the rule for the run graph to `rule`, in the place of the one before.
    pub(crate) fn run_graph(&self, rule: &str) {
        let home = self.home.path().join("fastgate");
        let new = home.join("fastgate.yaml");
        let (config, start) = match new.is_file() {
            true => (new, RULE),
            false => (home.join("fastgate.toml"), OLD_RULE),
        };
        let before = fs::read_to_string(&config).expect("the config");
        let others = before.split(start).next().unwrap_or_default();
        fs::write(config, format!("{others}{start}'{rule}'\n")).expect("the config");
    }
}
