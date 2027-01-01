//! Reads project and global config into the typed model, with precedence and the source of every value.
//!
//! [`load`] finds `.fastgate/fastgate.yaml`, reads it and the files beside it into a tree where
//! every value keeps its source, reads the typed [`project::ProjectFile`] from the tree, and
//! resolves it into a [`Config`] that holds the selection [`crate::select::Model`]. Every fault is a
//! [`fastgate_diag::Diagnostic`] with the file, line, column and key.

// A diagnostic is large, and it travels only on the cold path of a failed load, where its size
// costs nothing that matters.

pub mod build;
pub mod de;
pub mod edit;
pub mod form;
mod ignored;
pub mod keys;
pub mod load;
pub mod plain;
pub mod secret;
pub mod session_environment;
pub mod spot;
#[cfg(any(test, feature = "test-project"))]
pub mod test_project;
pub mod tree;
pub mod view;

pub use build::ROOT_WORD;
pub use build::before::{Prerequisite, PrerequisiteId};
pub use build::checks::Check;
pub use build::gate::WithoutPaths;
pub use build::graph::{JobId, RunGraph};
pub use build::inspect::ProjectRules;
pub use build::join::Place;
pub use build::recipes::{Block, Filled, Recipes, follows_scripts};
pub use build::resolve::{Config, Log, RustBuilds};
pub(crate) use build::runs::suite_owns_flag;
pub use build::runs::{
    CDataReaders, CReader, DEFAULT_TIMEOUT, DataReaders, GoTest, Names, PerFile, PytestShare,
    PytestWorkers, Reader, Requests, Run, RunKind, RustBuild, RustGroup, RustScope, RustShare,
    RustTargets, RustTest, Step, StepPath, Suite, SuiteTool,
};
pub use build::secrets::{AcceptedSecret, Secrets};
pub use build::settings::{
    BuildSettings, EffectiveSettings, KeyParticipation, RunSettings, SETTINGS_SCHEMA,
    TargetSetting, TargetSettingsReport, stores_verdict_pass,
};
pub use build::skips::{Skip, SkipEntry};
pub use build::vulnerabilities::{Accepted, Vulnerabilities};
pub use form::keys::rules::InspectLevel;
pub use form::lower::{Absent, Lack};
pub use ignored::{Entry as IgnoredEntry, IgnoreList};
pub use keys::options::{CONFIG_DIR, FlagValue, OPTIONS, OptionDef};
pub use keys::project::CacheSection;
pub use keys::recipe::{Language as CodeLanguage, Requested};
pub use keys::reuse::Reuse;
pub use keys::secrets::{Level, Sure};
pub use keys::share_builds::ShareBuilds;
pub use keys::test_profile::{
    DebugInfo, DebugName, OptLevel, PackageProfile, ProfileSection, ProfileValue, SizeMode,
    SplitDebuginfo, TestProfile,
};
pub use keys::{global, options, project};
pub use load::process::env_vars;
pub use load::{
    ConfigFile, Find, IGNORED, LOCAL_FOLDER, Layer, LayerKind, LoadOptions, Loaded, LoadedGlobal,
    MachineFolder, OLDEST_CONFIG, PROJECT_FOLDER, asks_to_report, check_updates, find,
    folder_is_home, in_project_folder, is_config_file, is_private_file, load, load_global,
    project_id_hint, root_of,
};
pub use tree::source::Source;
pub use view::show;
#[cfg(feature = "schema")]
pub use view::{catalogue, explain, schema};

mod fast_ignore;
pub use fast_ignore::{FastIgnore, IgnoreDecision, Reopens};
