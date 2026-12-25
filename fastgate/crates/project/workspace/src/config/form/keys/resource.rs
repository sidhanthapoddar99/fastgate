//! `.fastgate/resources/<name>.yaml`: services that stay on while tests run, made of plain
//! commands.

use super::words::{Args, CommandLine, Commands, Env, Refresh, Request, Run, Text, Texts};
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// `.fastgate/resources/<name>.yaml`. A service is called `<file>.<service>`, and the file's name
/// alone means all of them. The options at the top hold for each service.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = ".fastgate/resources/<name>.yaml")
)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Resource {
    /// What the services are for. Normal: none.
    pub description: Option<Text>,
    /// Values for `{name}` in the commands. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// Variables of the commands. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// The services, by name.
    #[cfg_attr(feature = "schema", schemars(extend("minProperties" = 1)))]
    pub services: BTreeMap<String, Sourced<Service>>,
}

/// One service. Tests that want the same service share it, also from several worktrees.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Service {
    /// What the service is. Normal: none.
    pub description: Option<Text>,
    /// Services of this file that start first and end last. Normal: none.
    #[serde(default)]
    pub depends_on: Texts,
    /// What must be different in each run, by the variable that gets it: `port`, `name` or
    /// `folder`. The service keeps it for as long as it lives. Normal: none.
    #[serde(default)]
    pub request: Request,
    /// The commands that start it. They run once, and again when something that the service counts
    /// changed. Normal: none, for something that already runs elsewhere.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Option<Sourced<Run>>,
    /// Asks whether it is still there, once in each run. When it fails, `cleanup` and `run` follow.
    /// Normal: the answer of a requested port.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub ready: Option<Sourced<CommandLine>>,
    /// Makes its data new: at the start of a run, and when a boundary asks. Normal: none.
    pub refresh: Option<Sourced<Refresh>>,
    /// Ends what `run` started: when nobody needs it, after a crash, and before it starts anew. It
    /// must do no harm when it runs twice. Normal: none.
    pub cleanup: Option<Sourced<Commands>>,
    /// Variables of the commands. They win over the ones at the top, name by name. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// Names that reach the tests: from `env`, `request`, or written to `$FASTGATE_ENV`. Everything
    /// else stays inside. Normal: none.
    #[serde(default)]
    pub export: Texts,
    /// Files that the commands open, from the project's main folder. A script that a command names
    /// counts by itself, and `[]` says that it opens no other file. Normal: none, so `run` is never
    /// repeated for a file.
    pub reads: Option<Texts>,
    /// Files that the commands make in the project. Such a service is not shared between
    /// worktrees. Normal: none.
    #[serde(default)]
    pub writes: Texts,
    /// Values for `{name}` in the commands. They win over the ones at the top, and a boundary's win
    /// over them. Normal: none.
    #[serde(default)]
    pub args: Args,
    /// So many tests may use it at the same time. Normal: no limit.
    pub at_once: Option<Sourced<NonZeroU32>>,
    /// How long its commands may take. Normal: `60m`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// `false`: a check that uses it runs every time. Normal: `true`.
    pub reuse: Option<Sourced<bool>>,
    /// The folder where the commands start. Normal: the project's main folder.
    pub root: Option<Text>,
}

impl Resource {
    /// Every service with the file's `args` and `env` under its own, by name.
    pub fn parts(&self) -> Vec<(&str, Service)> {
        self.services
            .iter()
            .map(|(name, service)| {
                let mut service = service.value.clone();
                super::words::below(&mut service.args, &self.args);
                super::words::below(&mut service.env, &self.env);
                (name.as_str(), service)
            })
            .collect()
    }
}
