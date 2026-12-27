//! Per-run monotonic stage timers and exact repeated-work counters.
//!
//! Each process of a run shares one monotonic origin (microseconds since boot) passed via a
//! `TraceSeed`. Workers return their spans and counts inside their sealed report packet so the
//! coordinator and starter merge them into one timeline.

mod classify;
mod store;
mod types;

pub use types::{Counts, PreExec, ProcessRole, StageSpan, TracePacket, TraceSeed};

use crate::deadline::monotonic_now;
use std::process::Command;
use std::sync::OnceLock;
use store::Recorder;

/// Leading argv marker used to carry a serialized `TraceSeed` across re-exec and worker launch.
pub const ARG_MARKER: &str = "__trace";

static RECORDER: OnceLock<Recorder> = OnceLock::new();

pub fn now_us() -> u64 {
    monotonic_now()
        .map(|d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Initializes the process trace recorder as the run starter if not already initialized.
pub fn init_starter() {
    let _ = RECORDER.get_or_init(|| Recorder::new(now_us(), ProcessRole::Starter, None));
}

/// Initializes the process trace recorder from a parent or pre-exec seed.
pub fn init_from_seed(seed: TraceSeed) {
    let arrived_us = now_us();
    let role = seed.role;
    let target = seed.target.clone();
    let rec = RECORDER.get_or_init(|| Recorder::new(seed.origin_us, role, seed.target));
    if let Some(pre) = seed.pre_exec {
        rec.merge(pre.packet);
        rec.push_discrete(
            "session_re_exec",
            role,
            target,
            pre.re_exec_start_us,
            arrived_us,
        );
    } else if let Some(launched_us) = seed.launched_us {
        rec.push_discrete("worker_start", role, target, launched_us, arrived_us);
    }
}

/// Updates this process's reported role once its worker plan is parsed.
pub fn set_role(role: ProcessRole) {
    if let Some(rec) = RECORDER.get() {
        rec.set_role(role);
    }
}

/// Builds a seed for a child worker sharing this run's monotonic clock origin.
pub fn seed_for_child(role: ProcessRole, target: Option<String>) -> Option<TraceSeed> {
    let rec = RECORDER.get()?;
    Some(TraceSeed {
        origin_us: rec.origin_us(),
        role,
        target,
        launched_us: Some(now_us()),
        pre_exec: None,
    })
}

/// Captures this process's spans and counts immediately before an in-place re-exec.
pub fn handoff_re_exec() -> Option<TraceSeed> {
    let rec = RECORDER.get()?;
    rec.count(|c| c.re_execs += 1);
    Some(TraceSeed {
        origin_us: rec.origin_us(),
        role: rec.role(),
        target: rec.default_target(),
        launched_us: None,
        pre_exec: Some(PreExec {
            packet: rec.snapshot(),
            re_exec_start_us: now_us(),
        }),
    })
}

/// RAII timer that records a discrete `StageSpan` on drop.
pub struct SpanGuard {
    name: &'static str,
    target: Option<String>,
    start_us: u64,
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        if let Some(rec) = RECORDER.get() {
            rec.push_discrete(
                self.name,
                rec.role(),
                self.target.take(),
                self.start_us,
                now_us(),
            );
        }
    }
}

/// RAII timer that folds high-frequency calls into one span per `(process, target, name)`.
pub struct AggSpanGuard {
    name: &'static str,
    target: Option<String>,
    start_us: u64,
}

impl Drop for AggSpanGuard {
    fn drop(&mut self) {
        if let Some(rec) = RECORDER.get() {
            rec.push_aggregated(self.name, self.target.take(), self.start_us, now_us());
        }
    }
}

/// Starts a discrete stage span using the process-default target.
pub fn span(name: &'static str) -> SpanGuard {
    SpanGuard {
        name,
        target: None,
        start_us: now_us(),
    }
}

/// Starts a discrete stage span explicitly tagged with `target`.
pub fn target_span(name: &'static str, target: impl Into<String>) -> SpanGuard {
    SpanGuard {
        name,
        target: Some(target.into()),
        start_us: now_us(),
    }
}

/// Starts an aggregated stage span (for per-case or per-binary work).
pub fn agg_span(name: &'static str) -> AggSpanGuard {
    AggSpanGuard {
        name,
        target: None,
        start_us: now_us(),
    }
}

/// Adds `total_us` spent on `name` within one piece of work that ran from `start_us` to `end_us`.
/// Rows fold as [`agg_span`]'s do: the total sums every piece's time and the calls count pieces.
pub fn agg_total(name: &'static str, (start_us, end_us): (u64, u64), total_us: u64) {
    if let Some(rec) = RECORDER.get() {
        rec.push_total(name, None, (start_us, end_us), total_us);
    }
}

/// Starts an aggregated stage span explicitly tagged with `target`.
pub fn agg_target_span(name: &'static str, target: impl Into<String>) -> AggSpanGuard {
    AggSpanGuard {
        name,
        target: Some(target.into()),
        start_us: now_us(),
    }
}

/// Time verifying the inputs of a service that uses a container engine, after it served a check.
pub const CONTAINER_SERVICE: &str = "container_service_proof";

pub fn observe_command(command: &Command) {
    if let Some(rec) = RECORDER.get() {
        classify::observe_command(rec, command);
    }
}

pub fn observe_words(words: &[String]) {
    if let Some(rec) = RECORDER.get() {
        classify::observe_words(rec, words);
    }
}

fn count(add: impl FnOnce(&mut Counts)) {
    if let Some(rec) = RECORDER.get() {
        rec.count(add);
    }
}

pub fn record_child_process() {
    count(|c| c.child_processes += 1);
}

pub fn record_config_load() {
    count(|c| c.config_loads += 1);
}

pub fn record_list_call() {
    count(|c| c.list_calls += 1);
}

pub fn record_worker_process() {
    count(|c| c.worker_processes += 1);
}

pub fn record_case_temp_dir() {
    count(|c| c.case_temp_dirs += 1);
}

pub fn record_poll_wakeup() {
    count(|c| c.poll_wakeups += 1);
}

pub fn record_input_snapshot() {
    count(|c| c.input_snapshots += 1);
}

pub fn record_files_hashed(files: u64) {
    count(|c| c.files_hashed += files);
}

pub fn record_ignored_inventory() {
    count(|c| c.ignored_inventories += 1);
}

pub fn record_ignored_walk() {
    count(|c| c.ignored_walks += 1);
}

pub fn record_ignored_folder_read() {
    count(|c| c.ignored_folder_reads += 1);
}

pub fn record_ignored_record_read() {
    count(|c| c.ignored_record_reads += 1);
}

pub fn record_ignored_files_stamped(files: u64) {
    count(|c| c.ignored_files_stamped += files);
}

/// Milliseconds since the trace's clock started, at the first process of this command.
pub fn elapsed_ms() -> f64 {
    RECORDER
        .get()
        .map_or(0.0, |rec| rec.relative_us(now_us()) as f64 / 1000.0)
}

pub fn merge(packet: TracePacket) {
    if let Some(rec) = RECORDER.get() {
        rec.merge(packet);
    }
}

pub fn snapshot() -> TracePacket {
    RECORDER
        .get()
        .map_or_else(TracePacket::default, Recorder::snapshot)
}

/// Snapshots this worker's trace and stamps its monotonic exit timestamp for launcher-retire timing.
pub fn snapshot_exit() -> TracePacket {
    let mut packet = snapshot();
    packet.exited_us = Some(now_us());
    packet
}

/// Marks the monotonic time when a supervised launcher process exited.
pub fn mark_launcher_exit() {
    if let Some(rec) = RECORDER.get() {
        rec.mark_launcher_exit(now_us());
    }
}

/// Merges a settled worker packet and records launcher retirement time when available.
pub fn merge_settled(mut packet: TracePacket) {
    let exited_us = packet.exited_us.take();
    merge(packet);
    if let (Some(rec), Some(start_us)) = (RECORDER.get(), exited_us)
        && let Some(end_us) = rec.take_launcher_exit()
        && end_us >= start_us
    {
        rec.push_discrete("launcher_retire", rec.role(), None, start_us, end_us);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_packet_merges_and_sorts_deterministically() {
        let mut a = TracePacket {
            stages: vec![StageSpan {
                name: "report".into(),
                process: ProcessRole::Starter,
                target: None,
                start_ms: 10.0,
                end_ms: 12.5,
                total_ms: None,
                calls: None,
            }],
            counts: Counts {
                config_loads: 2,
                git_processes: 3,
                ..Counts::default()
            },
            exited_us: None,
            omitted: false,
        };
        let b = TracePacket {
            stages: vec![StageSpan {
                name: "config_load".into(),
                process: ProcessRole::Worker,
                target: Some("alpha".into()),
                start_ms: 1.5,
                end_ms: 4.0,
                total_ms: None,
                calls: None,
            }],
            counts: Counts {
                config_loads: 1,
                list_calls: 2,
                ..Counts::default()
            },
            exited_us: None,
            omitted: false,
        };
        a.merge(b);
        a.sort();
        assert_eq!(a.stages[0].name, "config_load");
        assert_eq!(a.stages[1].name, "report");
        assert_eq!(a.counts.config_loads, 3);
        assert_eq!(a.counts.git_processes, 3);
        assert_eq!(a.counts.list_calls, 2);
    }
}
