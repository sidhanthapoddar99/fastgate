//! Step 18 indexes the full runs, those given no `--filter` or `--case`, by start, of every
//! project and of each, because the live view's list of runs leaves narrowed runs out at first and
//! counts the rest of a range along these without reading a kept command. Each holds `filter`,
//! always null in it, only so SQLite can see the condition is met without reading the command.

pub(super) const FULL_RUNS: &str = "
CREATE INDEX command_run_full_by_start ON command_run (started_ms, filter) WHERE filter IS NULL;
CREATE INDEX command_run_full_by_project ON command_run (project, started_ms, filter) WHERE filter IS NULL;
";
