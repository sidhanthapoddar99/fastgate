//! A machine whose run graph decides what runs.

use super::Sample;
use std::fs;

impl Sample {
    /// Lets the run graph decide, and not the kept passes.
    pub(crate) fn lets_the_graph_decide(&self) {
        let config = self.home.path().join("fastgate/fastgate.toml");
        let before = fs::read_to_string(&config).expect("the config");
        let decides = format!("{before}\n[cache]\nrun-graph = 'decide'\n");
        fs::write(config, decides).expect("the config");
    }
}
