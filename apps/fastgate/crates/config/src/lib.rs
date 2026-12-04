//! Reads project and global config into the typed model, with precedence and the source of every value.
//!
//! [`load`] finds `fastgate.toml`, reads it into a tree where every value keeps its source,
//! reads the typed [`project::ProjectFile`] from the tree, and resolves it into a [`Config`] that
//! holds the selection [`fastgate_select::Model`]. Every fault is a
//! [`fastgate_diag::Diagnostic`] with the file, line, column and key.

// A diagnostic is large, and it travels only on the cold path of a failed load, where its size
// costs nothing that matters.

pub mod build;
pub mod de;
pub mod keys;
pub mod load;
pub mod secret;
pub mod session_environment;
pub mod tree;
pub mod view;

pub use build::amount::{self, Amount};
pub use build::checks::Check;
pub use build::graph::{JobId, RunGraph};
pub use build::resolve::{Config, Log};
pub use build::runs::{
    CargoTest, CargoTestScope, CommandPresubmit, DEFAULT_TIMEOUT, GoTest, Nextest, PerFile,
    PrepareOutput, Run, RunKind, RustBuild, RustPresubmit, RustTargets, Step, StepPath,
    command_presubmit_paths,
};
pub use keys::database;
pub use keys::options::{CONFIG_DIR, CONFIG_ENV, FlagValue, OPTIONS, OptionDef};
pub use keys::project::CacheSection;
pub use keys::{global, options, project};
pub use load::process::env_vars;
pub use load::{
    ConfigFile, EXTRA_FILE, Find, IncludeGlobs, LOCAL_FILE, Layer, LayerKind, LoadOptions, Loaded,
    LoadedGlobal, MachineFolder, PROJECT_FILE, find, load, load_global,
};
pub use tree::source::Source;
pub use view::{explain, schema, show};
