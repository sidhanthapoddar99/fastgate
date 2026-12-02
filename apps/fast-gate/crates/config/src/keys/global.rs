//! The keys of the global config, `config.toml` in fast-gate's home: machine settings that are
//! not any one project's. These types are its one definition, as `project` is for the project file.

use crate::de::Sourced;
use crate::keys::project::{Defaults, LogSection};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `~/.fastgate/config.toml`, or `$FASTGATE_HOME/config.toml`. Every fast-gate version on the
/// machine reads it, so a section or key this version does not know is a warning, and is ignored.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(title = "fast-gate global config")]
pub struct GlobalFile {
    /// This machine's defaults for every project. A project's own `[defaults]` win over them.
    #[serde(default)]
    pub defaults: Defaults,
    /// Resource budgets for the broker’s test PostgreSQL servers.
    #[serde(default)]
    pub db: super::database::DbSection,
    /// How much of the machine fast-gate leaves free for everything else, and how its runs share
    /// the rest. Every fast-gate run on the machine, from every project and worktree, waits in one
    /// queue until its share fits.
    #[serde(default)]
    pub reserve: Reserve,
    /// Retained native build output on tmpfs, across all checkouts on this machine.
    #[serde(default)]
    pub builds: Builds,
    /// Retention of completed run folders and reusable cache entries.
    #[serde(default)]
    pub cache: CacheRetention,
    /// This machine's log setting for every project. A project's own `[log]` wins over it.
    #[serde(default)]
    pub log: LogSection,
}

/// `[cache]`: retention in the fast-gate home. Sizes refer to file contents, in bytes.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct CacheRetention {
    /// Days to keep run artifacts and their retained logs.
    pub keep_days: std::num::NonZeroU32,
    /// Bytes of stored passing results to keep per project. Zero drops all passes.
    pub max_pass_bytes: u64,
    /// Bytes of trace history and check memos to keep per project. Zero drops all history.
    pub max_trace_bytes: u64,
}

impl Default for CacheRetention {
    fn default() -> Self {
        Self {
            keep_days: std::num::NonZeroU32::new(30).unwrap(),
            max_pass_bytes: 512 << 20,
            max_trace_bytes: 64 << 20,
        }
    }
}

/// `[builds]`: capacity for verified RAM-backed native build targets.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Builds {
    /// Machine-wide RAM cache budget. If unset, use one eighth of host RAM, limited by
    /// the memory reserve and floor and rounded down to whole GiB. Use "0GiB" to disable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub ram_budget: Option<Sourced<String>>,
}

impl Builds {
    /// Resolve an explicit cache budget, including zero.
    pub fn budget_bytes(&self, memory_total: u64) -> fast_gate_diag::Result<Option<u64>> {
        use crate::amount::{self, Unit};
        use fast_gate_diag::codes::queue::BAD_AMOUNT;

        self.ram_budget
            .as_ref()
            .map(|setting| {
                amount::parse(&setting.value, Unit::Memory)
                    .map(|value| value.of(memory_total))
                    .map_err(|why| Box::new(setting.diagnostic(&BAD_AMOUNT, why)))
            })
            .transpose()
    }
}

/// `[reserve]`: the machine's reserve and the queue's rules.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Reserve {
    /// CPU threads left free for everything else: a count, such as `8`, or a percentage of the
    /// machine's threads, such as `25%`.
    #[serde(default = "default_reserve_cpu")]
    #[schemars(regex(pattern = crate::build::amount::THREADS_PATTERN))]
    pub cpu: Sourced<String>,
    /// Memory left free for everything else: a size, such as `16GiB`, or a percentage of the
    /// machine's memory, such as `20%`. If unset, keep the smaller of 20% and 8 GiB, raised
    /// to the hard memory floor when needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub memory: Option<Sourced<String>>,
    /// No new run starts while the machine's available memory is below this, whatever the
    /// ledger says: a size, such as `1.5GiB`, or a percentage of the machine's memory.
    #[serde(default = "default_memory_floor")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub memory_floor: Sourced<String>,
    /// Free space kept on each known output filesystem, excluding tmpfs. A percentage is
    /// resolved against that filesystem's capacity. Zero disables the floor.
    #[serde(default = "default_disk_floor")]
    #[schemars(regex(pattern = crate::build::amount::MEMORY_PATTERN))]
    pub disk_floor: Sourced<String>,
    /// Clear incremental state in idle Cargo profiles when the disk floor would block admission.
    #[serde(default = "default_sweep_all_incremental")]
    pub sweep_all_incremental: Sourced<bool>,
    /// The share of fast-gate's budget that only edit-loop runs, a single test or a name
    /// filter, may use, so a machine full of suites still starts one test at once: a percentage.
    #[serde(default = "default_edit_lane")]
    #[schemars(regex(pattern = crate::build::amount::PERCENT_PATTERN))]
    pub edit_lane: Sourced<String>,
    /// How long a run may wait before nothing new may pass it: whole numbers with units `h`, `m`,
    /// `s` and `ms`, such as `10m`.
    #[serde(default = "default_starve_after")]
    #[schemars(regex(pattern = crate::build::duration::PATTERN), length(min = 1))]
    pub starve_after: Sourced<String>,
}

impl Default for Reserve {
    fn default() -> Self {
        Self {
            cpu: default_reserve_cpu(),
            memory: None,
            memory_floor: default_memory_floor(),
            disk_floor: default_disk_floor(),
            sweep_all_incremental: default_sweep_all_incremental(),
            edit_lane: default_edit_lane(),
            starve_after: default_starve_after(),
        }
    }
}

fn default_reserve_cpu() -> Sourced<String> {
    Sourced::default_value("25%".to_owned())
}

fn default_memory_floor() -> Sourced<String> {
    Sourced::default_value("1.5GiB".to_owned())
}

fn default_disk_floor() -> Sourced<String> {
    Sourced::default_value("5%".to_owned())
}

fn default_sweep_all_incremental() -> Sourced<bool> {
    Sourced::default_value(true)
}

fn default_edit_lane() -> Sourced<String> {
    Sourced::default_value("15%".to_owned())
}

fn default_starve_after() -> Sourced<String> {
    Sourced::default_value("10m".to_owned())
}

/// The top-level keys of [`GlobalFile`].
pub const GLOBAL_KEYS: &[&str] = &["defaults", "reserve", "builds", "log", "db", "cache"];

/// The sections a global config shares with project files. They are the lowest file layer
/// under the project's own values.
pub const SHARED_SECTIONS: &[&str] = &["defaults", "log"];

/// The file's name inside fast-gate's home.
pub const GLOBAL_FILE: &str = "config.toml";
