//! The sections of `~/.fastgate/fastgate.yaml` that hold for the whole computer: what stays free on
//! it, builds in memory, and how long fastgate keeps what it stored.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `retention`: retention in the fastgate home. Sizes are in bytes.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct RetentionSection {
    /// Bytes of result files to keep per project on manual prune. Graph retention is independent.
    pub max_pass_bytes: u64,
    /// Bytes of old history and check memos to keep per project. Zero drops all history.
    pub max_trace_bytes: u64,
    /// How many days with commands the history keeps, for Analytics and the live view: every
    /// command, what failed and the sums of each day. A longer
    /// history makes the store larger. The newest 50 runs of each target always stay, because the
    /// queue plans with them.
    #[cfg_attr(feature = "schema", schemars(range(min = 7, max = 365)))]
    pub history_days: u32,
    /// For how many days without use fastgate keeps what a later run would only make again: stored
    /// passes, the logs and reports of runs, and the build folders in fastgate's home. A day more
    /// for a project's run graph. The newest pass of each target stays until it is 30 days old. A
    /// project's own build folders have separate rules. It cannot be more than 30,
    /// because no pass answers for longer.
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 30)))]
    pub cache_days: u32,
    /// Soft limit per Cargo build folder in a checkout on Linux and macOS. Above it, remove
    /// older copies of workspace units. Keep the newest of each kind and recent builds.
    /// Use bytes, a size such as 40GiB, or 0 or never to turn the limit off. Normal: 40GiB.
    #[serde(deserialize_with = "checkout_limit")]
    #[cfg_attr(feature = "schema", schemars(schema_with = "limit_schema"))]
    pub checkout_builds: u64,
    /// After a run, a gate or a lint on Linux and macOS, remove incremental copies unused for this many
    /// days in checkouts and lint builds. Shared Rust build lanes use a separate rule. They
    /// keep units used in the last five days on which the lane compiled code. Zero turns off
    /// automatic cleanup of both kinds and of unused build folders in fastgate's home.
    #[cfg_attr(feature = "schema", schemars(range(max = 30)))]
    pub old_builds_after_days: u32,
    /// How many incremental versions per crate to keep in checkouts and lint builds.
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 32)))]
    pub old_builds_keep: u32,
    /// How many of the newest commands the live view reads with each document, of the project it
    /// shows: the runs its other pages look through, and the Runs page's rows until its first
    /// window comes. The Runs page lists every kept command, read in windows about the rows on
    /// the screen. `fastgate status --machine` lists 100 unless `--runs` says. The store keeps
    /// every command of `history-days`, however many this is.
    #[cfg_attr(feature = "schema", schemars(range(min = 100, max = 10_000)))]
    pub listed_runs: u32,
}

fn checkout_limit<'de, D: serde::Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Limit {
        Bytes(u64),
        Text(String),
    }
    match Limit::deserialize(input)? {
        Limit::Bytes(bytes) => Ok(bytes),
        Limit::Text(text) if text == "never" => Ok(0),
        Limit::Text(text) => super::resource::memory(&text)
            .ok_or_else(|| serde::de::Error::custom("use bytes, a size such as 40GiB, 0 or never")),
    }
}

#[cfg(feature = "schema")]
fn limit_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [
            {"type": "integer", "minimum": 0},
            {"const": "never"},
            {"type": "string", "pattern": super::resource::MEMORY_PATTERN}
        ]
    })
}

/// The days `history-days` takes.
pub const HISTORY_DAYS: std::ops::RangeInclusive<u32> = 7..=365;
/// The days `cache-days` takes. The end is how long a stored pass answers: the failure that ended
/// one is forgotten a day later, so a pass that is kept for longer could answer again.
pub const CACHE_DAYS: std::ops::RangeInclusive<u32> = 1..=30;
/// The days `old-builds-after-days` takes; 0 is off.
pub const OLD_BUILDS_AFTER_DAYS: std::ops::RangeInclusive<u32> = 0..=30;
/// The versions of a crate `old-builds-keep` takes.
pub const OLD_BUILDS_KEEP: std::ops::RangeInclusive<u32> = 1..=32;
/// The commands `listed-runs` takes.
pub const LISTED_RUNS: std::ops::RangeInclusive<u32> = 100..=10_000;

impl Default for RetentionSection {
    fn default() -> Self {
        Self {
            max_pass_bytes: 512 << 20,
            max_trace_bytes: 64 << 20,
            history_days: 90,
            cache_days: 30,
            checkout_builds: 40 << 30,
            old_builds_after_days: 2,
            old_builds_keep: 8,
            listed_runs: 1_000,
        }
    }
}

/// `ram`: capacity for verified RAM-backed native build targets.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RamSection {
    /// Machine-wide RAM build budget. A positive value opts into builds on an existing tmpfs.
    /// If unset or zero, builds stay on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::MEMORY_PATTERN)))]
    pub budget: Option<Sourced<String>>,
    /// Release a checkout's RAM after this long without a Rust build. Use `never` to turn
    /// off timed cleanup. Normal: `4h`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = format!("^never$|{}", fastgate_base::duration::PATTERN)), length(min = 1)))]
    pub empty_after: Option<Sourced<String>>,
}

impl RamSection {
    /// The idle time before a checkout releases its builds, or none for `never`.
    pub fn empty_after(&self) -> fastgate_diag::Result<Option<std::time::Duration>> {
        let Some(setting) = &self.empty_after else {
            return Ok(Some(std::time::Duration::from_secs(4 * 3600)));
        };
        if setting.value == "never" {
            return Ok(None);
        }
        fastgate_base::duration::parse(&setting.value)
            .map(Some)
            .map_err(|why| {
                setting
                    .diagnostic(&fastgate_diag::codes::config::BAD_DURATION, why)
                    .boxed()
            })
    }

    /// Resolve an explicit cache budget, including zero.
    pub fn budget_bytes(
        &self,
        memory_total: impl FnOnce() -> fastgate_diag::Result<u64>,
    ) -> fastgate_diag::Result<Option<u64>> {
        use fastgate_base::amount::{self, Unit};
        use fastgate_diag::codes::queue::BAD_AMOUNT;

        self.budget
            .as_ref()
            .map(|setting| {
                let value = amount::parse(&setting.value, Unit::Memory)
                    .map_err(|why| Box::new(setting.diagnostic(&BAD_AMOUNT, why)))?;
                match value {
                    amount::Amount::Count(n) => Ok(n),
                    amount::Amount::Percent(_) => Ok(value.of(memory_total()?)),
                }
            })
            .transpose()
    }
}

/// `reserve`: the machine's reserve and the queue's rules.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Reserve {
    /// CPU threads left free for everything else: a count, such as `8`, or a percentage of the
    /// machine's threads, such as `25%`.
    #[serde(default = "default_reserve_cpu")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::THREADS_PATTERN)))]
    pub cpu: Sourced<String>,
    /// Memory left free for everything else: a size, such as `16GiB`, or a percentage of the
    /// machine's memory, such as `20%`. If unset, keep the smaller of 20% and 8 GiB, raised
    /// to the hard memory floor when needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::MEMORY_PATTERN)))]
    pub memory: Option<Sourced<String>>,
    /// No new run starts while the machine's available memory is below this, whatever the
    /// ledger says: a size, such as `1.5GiB`, or a percentage of the machine's memory.
    #[serde(default = "default_memory_floor")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::MEMORY_PATTERN)))]
    pub memory_floor: Sourced<String>,
    /// Free space that stays on every disk that a run writes to: a size, such as `20GiB`, or a
    /// percentage of that disk. No new run starts below it, and zero turns it off. Normal: `5%`,
    /// and never more than 40 GiB. A value that stands here counts as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::amount::MEMORY_PATTERN)))]
    pub disk_floor: Option<Sourced<String>>,
    /// How long a run may wait before nothing new may pass it: whole numbers with units `h`, `m`,
    /// `s` and `ms`, such as `10m`.
    #[serde(default = "default_starve_after")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub starve_after: Sourced<String>,
    /// What happens to the CPU threads `cpu` keeps free while one run is alone on the machine.
    #[serde(default)]
    pub idle_cores: Sourced<IdleCores>,
    /// How the programs a run starts share busy cores with the other programs of the machine.
    #[serde(default)]
    pub priority: Sourced<RunPriority>,
}

/// What a run that is alone may do with the threads the reserve keeps free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum IdleCores {
    /// The reserve stays free, also when nothing else runs.
    #[default]
    Keep,
    /// A run that is alone also uses the reserve, less what other programs use. When another run
    /// comes, it goes down to an even part as its targets end, so it then takes longer.
    Lend,
}

/// The priority of the programs a run starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum RunPriority {
    /// The priority of the shell that started fastgate. Rust builds are a step lower.
    #[default]
    Normal,
    /// Builds, tests and checks give way to every other program when the cores are full.
    /// Containers keep the priority Docker gives them.
    Low,
}

impl Default for Reserve {
    fn default() -> Self {
        Self {
            cpu: default_reserve_cpu(),
            memory: None,
            memory_floor: default_memory_floor(),
            disk_floor: None,
            starve_after: default_starve_after(),
            idle_cores: Sourced::default(),
            priority: Sourced::default(),
        }
    }
}

fn default_reserve_cpu() -> Sourced<String> {
    Sourced::default_value("25%".to_owned())
}

fn default_memory_floor() -> Sourced<String> {
    Sourced::default_value("1.5GiB".to_owned())
}

fn default_starve_after() -> Sourced<String> {
    Sourced::default_value("10m".to_owned())
}
