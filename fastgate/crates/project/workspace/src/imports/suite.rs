//! The settings of a test tool that reach a suite from any folder above it.

use super::{js, python};

/// The language of a suite.
#[derive(Clone, Copy)]
pub enum Suite {
    Python,
    Web,
}

impl Suite {
    /// Whether the suite's tools find a file of this name by walking up from the tests.
    pub fn parent_config(self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        let name = lower.as_str();
        match self {
            Self::Python => name == "conftest.py" || python::CONFIGS.contains(&name),
            Self::Web => {
                js::is_config(name)
                    || name.starts_with(".babelrc")
                    || name.starts_with("tsconfig")
                    || name.starts_with("jsconfig")
            }
        }
    }
}
