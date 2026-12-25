mod asked_to_end;
mod build_folder;
mod dispatch;
mod elsewhere;
mod ending;
mod events;
mod form;
mod frame;
mod gate_memory;
mod grant_pressure;
mod graph_queue;
mod hanging;
mod kept_costs;
mod kept_records;
mod killed_run;
mod learned_memory;
mod parts;
mod plan;
mod run;
mod run_ids;
mod services_live;
mod session_environment;
mod stage_timers;
mod start_room;
mod steps;
mod stop_grace;
mod terminal;
mod time_cap;
mod usual_time;
mod verdict_cache;

mod db_live;

/// The line of a check, `api.unit`, that passes.
const UNIT: &str = "  unit: { type: test, run: ['true'], reads: [] }\n";

/// Gives the sample one boundary, `api`, with these checks, each a line of its `custom`.
#[track_caller]
fn checks(sample: &crate::common::Sample, lines: &str) {
    let api = format!("paths: ['**']\ncustom:\n{lines}");
    sample.config(&[("boundaries/api.yaml", &api)]);
}
