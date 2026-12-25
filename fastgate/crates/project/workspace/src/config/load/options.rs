//! What a load reads beside the files themselves.

use crate::config::keys::options::FlagValue;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Where the project file is: walked up to from a folder, or named outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Find {
    /// The first `.fastgate/fastgate.yaml` in this folder or one above it.
    Upward(PathBuf),
    /// This file. The folder above its `.fastgate` is the project root.
    File(PathBuf),
}

/// Everything a load reads besides the files themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadOptions {
    pub find: Find,
    /// fastgate's home, which holds the global config. `None` reads no global config.
    pub home: Option<PathBuf>,
    /// The `FASTGATE_*` variables.
    pub env: BTreeMap<String, String>,
    /// Option values from flags, in the order given; a later one wins.
    pub flags: Vec<FlagValue>,
    /// The running fastgate version, compared against `min-version` when the project has one.
    pub running_version: Option<String>,
}

impl LoadOptions {
    /// Options with no global config, variables or flags: the project's files alone.
    pub fn files_only(find: Find) -> Self {
        Self {
            find,
            home: None,
            env: BTreeMap::new(),
            flags: Vec::new(),
            running_version: None,
        }
    }

    /// The `--set <key>=<value>` overrides passed on the command line, in order.
    pub fn set_args(&self) -> Vec<&str> {
        self.flags
            .iter()
            .filter_map(|flag| match flag {
                FlagValue::Set(raw) => Some(raw.as_str()),
                FlagValue::Option { .. } => None,
            })
            .collect()
    }
}
