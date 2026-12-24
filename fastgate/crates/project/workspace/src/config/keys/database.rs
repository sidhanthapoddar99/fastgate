//! `[database.<name>]` in `fastgate.toml`, and `[db]` in the global config: the test database
//! broker's keys. The broker reads the resolved values, never this file.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One test database: the server image, the template's recipe, and what each test case gets.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(extend("required" = ["image", "schemas", "build-template"])))]
pub struct DatabaseDef {
    /// The PostgreSQL image the server runs, such as `postgres:19.0`. Pin the version production
    /// runs, from a Debian image, because PostgreSQL needs more processor time on an `-alpine` one.
    /// The server is keyed by the image's content ID, so a moved tag starts a new server.
    pub image: Sourced<String>,
    /// Server settings, `name=value`, each passed as `-c name=value`, such as
    /// `default_toast_compression=pglz`. The broker adds `fsync=off`, `synchronous_commit=off`,
    /// `full_page_writes=off` and the connection limit after these.
    #[serde(default)]
    pub settings: Vec<String>,
    /// Arguments for `initdb`, such as `--no-data-checksums`.
    #[serde(default)]
    pub initdb_args: Vec<String>,
    /// The schema names the template holds, such as `test_template`. In each copy every one is
    /// renamed to a fresh `test_<32 hex>`. At least one.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub schemas: Sourced<Vec<String>>,
    /// Globs, relative to the project root, of every file the template is built from, such as the
    /// migrations and the script that applies them. A change to any of them builds a new template.
    /// At least one. A word of `build-template` that names a project file is hashed too. Under
    /// `--changed`, a changed, added or deleted file that one of them names selects every target on
    /// the database. Git lists no ignored file, so a new file that Git ignores selects a target
    /// when the project restores it with a `!` line in `.fastignore`.
    #[serde(default)]
    pub inputs: Sourced<Vec<String>>,
    /// The program and its arguments that migrate one schema of the template, run from the project
    /// root once per schema, with `FASTGATE_DB_URL` naming that schema.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub build_template: Sourced<Vec<String>>,
    /// Variables for `build-template`. Values take `{url}`, `{schema}`, `{base-url}`,
    /// `{database}`, `{root}`, the checkout's own path, and `{container}`, the Docker id of the
    /// server's container, which a migration container joins with `--network container:<id>`. A
    /// table that names it has a server with a network and a published port of its own.
    #[serde(default)]
    pub build_env: BTreeMap<String, String>,
    /// Servers to spread copies over. More than one only where one published port runs out of
    /// source ports, as Docker Desktop's forwarder does under a connection per query.
    #[serde(default = "one")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 16)))]
    pub shards: Sourced<u16>,
    /// The most connections one test case holds at once on its copy, such as the size of the pool
    /// the code under test opens. Each case's role gets this limit, and the run admits only as many
    /// cases at once as the server has connections for, so every machine gives a case the same
    /// limit. Defaults to 16. A case that needs more fails with FG7022.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 9995)))]
    pub connections_per_case: Option<Sourced<u32>>,
    /// Variables each test gets. Values take `{url}`, `{url:N}`, `{urls}` (every schema's URL,
    /// separated by spaces), `{schema}`, `{schema:N}`, `{base-url}`, `{database}`, `{root}` and
    /// `{container}`.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Runs once on a fresh copy before its template schemas receive their new names.
    /// Use the base URL to register the planned names. Requires ordinary, unpooled copies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_rename: Option<HookDef>,
    /// A command run after a copy is made, before the test starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_copy: Option<HookDef>,
    /// A command run after the test ends, before the copy is dropped: it removes what `after-copy`
    /// made outside the database.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_drop: Option<HookDef>,
    /// What the database is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn one() -> Sourced<u16> {
    Sourced::default_value(1)
}

/// The connections a case may hold when its database declares none. Every machine gives the same,
/// so a case's verdict never depends on how many cases run beside it.
pub const DEFAULT_CONNECTIONS_PER_CASE: u32 = 16;

impl DatabaseDef {
    /// The connections each case may hold at once: `connections-per-case`, or the default.
    pub fn connections_per_case(&self) -> u32 {
        self.connections_per_case
            .as_ref()
            .map_or(DEFAULT_CONNECTIONS_PER_CASE, |n| n.value)
    }

    /// Why this database cannot serve a runner's own workers, whose URLs go into `variable`.
    pub(in crate::config) fn worker_error(&self, variable: &str) -> Option<&'static str> {
        if self.shards.value != 1
            || self.before_rename.is_some()
            || self.after_copy.is_some()
            || self.before_drop.is_some()
        {
            return Some("needs one controller shard and no per-case hooks for pytest");
        }
        fastgate_base::env::worker_database_env_error(&self.env, variable)
    }
}

/// How often a hook expands its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum HookExpansion {
    /// Once with the copy's first schema.
    Copy,
    /// Once for each schema with its own URL first.
    Schema,
}

/// A command run around a copy.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct HookDef {
    /// Expand `{schema}`, `{database}`, `{owner-pid}` and `{owner-birth}` in arguments.
    /// Omit for a literal command. URLs and credentials remain in the environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expand: Option<HookExpansion>,
    /// The program and its arguments, run from the project root with the test's variables,
    /// `FASTGATE_DB_URL` (the first schema's URL), `FASTGATE_DB_URLS` (every schema's, separated by
    /// spaces), `FASTGATE_DB_BASE_URL`, `FASTGATE_DB_NAME`, `FASTGATE_DB_SCHEMAS`,
    /// `FASTGATE_DB_CASE` (the case's name) `FASTGATE_DB_WRAPPER_PID` and `FASTGATE_DB_WRAPPER_BIRTH` (Linux process start ticks).
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub command: Sourced<Vec<String>>,
    /// Globs over case names, such as `canvas_http_ws::*`. Empty or absent: every case.
    #[serde(default)]
    pub cases: Sourced<Vec<String>>,
}

/// `[db]` in the global config: how large each test server may grow on this machine.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct DbSection {
    /// The memory cap of each server container, in Docker's form, such as `3g`.
    #[serde(default = "memory")]
    pub memory: String,
    /// The size of each server's in-memory data folder, in Docker's form, such as `2g`.
    #[serde(default = "tmpfs")]
    pub tmpfs: String,
    /// The connection limit of each server, from 10 to 10,000.
    #[serde(default = "max_connections")]
    #[cfg_attr(feature = "schema", schemars(range(min = 10, max = 10000)))]
    pub max_connections: u32,
    /// Minutes a shared server may sit with no run holding it before it stops itself. At least 1.
    #[serde(default = "idle_stop_minutes")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub idle_stop_minutes: u32,
}

impl Default for DbSection {
    fn default() -> Self {
        Self {
            memory: memory(),
            tmpfs: tmpfs(),
            max_connections: max_connections(),
            idle_stop_minutes: idle_stop_minutes(),
        }
    }
}

fn memory() -> String {
    "3g".into()
}
fn tmpfs() -> String {
    "2g".into()
}
fn max_connections() -> u32 {
    400
}
fn idle_stop_minutes() -> u32 {
    30
}

impl crate::config::Loaded {
    /// The global config's `[db]`, or its defaults when the global config sets none. The load
    /// already checked it, so a value that does not read is left at its default.
    pub fn global_db(&self) -> DbSection {
        self.layers
            .iter()
            .filter(|l| l.kind == crate::config::LayerKind::Global)
            .find_map(|l| l.tree.at(&["db"]))
            .and_then(|node| {
                crate::config::de::read(node, "db", &crate::config::de::Sink::default())
            })
            .unwrap_or_default()
    }
}
