//! What the run graph does on the machine of a sample.

use super::Sample;
use std::fs;

const RULE: &str = "\n[cache]\nrun-graph = ";

impl Sample {
    /// Lets the run graph decide, and not the kept passes.
    pub(crate) fn lets_the_graph_decide(&self) {
        self.run_graph("decide");
    }

    /// Sets the rule for the run graph to `rule`, in the place of the one before.
    pub(crate) fn run_graph(&self, rule: &str) {
        let config = self.home.path().join("fastgate/fastgate.toml");
        let before = fs::read_to_string(&config).expect("the config");
        let others = before.split(RULE).next().unwrap_or_default();
        fs::write(config, format!("{others}{RULE}'{rule}'\n")).expect("the config");
    }
}
