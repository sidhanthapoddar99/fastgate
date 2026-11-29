//! The keys of the global config, `config.toml` in fast-gate's home: machine settings that are
//! not any one project's. These types are its one definition, as `project` is for the project file.

use crate::keys::project::Defaults;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `~/.fastgate/config.toml`, or `$FASTGATE_HOME/config.toml`. It holds only the sections whose
/// owners exist in this version; any other section is an unknown key.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(title = "fast-gate global config")]
pub struct GlobalFile {
    /// This machine's defaults for every project. A project's own `[defaults]` win over them.
    #[serde(default)]
    pub defaults: Defaults,
}

/// The top-level keys of [`GlobalFile`].
pub const GLOBAL_KEYS: &[&str] = &["defaults"];

/// The sections a global config shares with project files. They are the lowest file layer
/// under the project's own values.
pub const SHARED_SECTIONS: &[&str] = &["defaults"];

/// The file's name inside fast-gate's home.
pub const GLOBAL_FILE: &str = "config.toml";
