//! Lock-minimal per-process recorder for monotonic spans and atomic counters.

use super::types::{Counts, ProcessRole, StageSpan, TracePacket, us_to_ms};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

struct AggEntry {
    start_us: u64,
    end_us: u64,
    total_us: u64,
    calls: u64,
}

#[derive(Default)]
struct SpanStore {
    discrete: Vec<StageSpan>,
    aggregated: BTreeMap<(ProcessRole, Option<String>, &'static str), AggEntry>,
    default_target: Option<String>,
}

pub(crate) struct Recorder {
    origin_us: u64,
    role: AtomicU8,
    spans: Mutex<SpanStore>,
    git_processes: AtomicU64,
    config_loads: AtomicU64,
    cargo_metadata_calls: AtomicU64,
    rustc_version_calls: AtomicU64,
    list_calls: AtomicU64,
    worker_processes: AtomicU64,
    case_temp_dirs: AtomicU64,
    poll_wakeups: AtomicU64,
    input_snapshots: AtomicU64,
    child_processes: AtomicU64,
    re_execs: AtomicU64,
    launcher_exit_us: AtomicU64,
    omitted: AtomicBool,
}

impl Recorder {
    pub(crate) fn new(origin_us: u64, role: ProcessRole, target: Option<String>) -> Self {
        Self {
            origin_us,
            role: AtomicU8::new(encode_role(role)),
            spans: Mutex::new(SpanStore {
                default_target: target,
                ..SpanStore::default()
            }),
            git_processes: AtomicU64::new(0),
            config_loads: AtomicU64::new(0),
            cargo_metadata_calls: AtomicU64::new(0),
            rustc_version_calls: AtomicU64::new(0),
            list_calls: AtomicU64::new(0),
            worker_processes: AtomicU64::new(0),
            case_temp_dirs: AtomicU64::new(0),
            poll_wakeups: AtomicU64::new(0),
            input_snapshots: AtomicU64::new(0),
            child_processes: AtomicU64::new(0),
            re_execs: AtomicU64::new(0),
            launcher_exit_us: AtomicU64::new(0),
            omitted: AtomicBool::new(false),
        }
    }

    pub(crate) fn origin_us(&self) -> u64 {
        self.origin_us
    }

    pub(crate) fn role(&self) -> ProcessRole {
        decode_role(self.role.load(Ordering::Relaxed))
    }

    pub(crate) fn set_role(&self, role: ProcessRole) {
        self.role.store(encode_role(role), Ordering::Relaxed);
    }

    pub(crate) fn default_target(&self) -> Option<String> {
        let store = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        store.default_target.clone()
    }

    pub(crate) fn relative_us(&self, now_us: u64) -> u64 {
        now_us.saturating_sub(self.origin_us)
    }

    pub(crate) fn push_discrete(
        &self,
        name: &str,
        role: ProcessRole,
        target: Option<String>,
        start_us: u64,
        end_us: u64,
    ) {
        let mut store = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        let resolved_target = target.or_else(|| store.default_target.clone());
        let start = self.relative_us(start_us);
        let end = self.relative_us(end_us).max(start);
        store.discrete.push(StageSpan {
            name: name.to_owned(),
            process: role,
            target: resolved_target,
            start_ms: us_to_ms(start),
            end_ms: us_to_ms(end),
            total_ms: None,
            calls: None,
        });
    }

    pub(crate) fn push_aggregated(
        &self,
        name: &'static str,
        target: Option<String>,
        start_us: u64,
        end_us: u64,
    ) {
        let role = self.role();
        let mut store = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        let resolved_target = target.or_else(|| store.default_target.clone());
        let start = self.relative_us(start_us);
        let end = self.relative_us(end_us).max(start);
        let dur = end.saturating_sub(start);
        store
            .aggregated
            .entry((role, resolved_target, name))
            .and_modify(|entry| {
                entry.start_us = entry.start_us.min(start);
                entry.end_us = entry.end_us.max(end);
                entry.total_us = entry.total_us.saturating_add(dur);
                entry.calls = entry.calls.saturating_add(1);
            })
            .or_insert(AggEntry {
                start_us: start,
                end_us: end,
                total_us: dur,
                calls: 1,
            });
    }

    pub(crate) fn merge(&self, packet: TracePacket) {
        self.add_counts(&packet.counts);
        if packet.omitted {
            self.omitted.store(true, Ordering::Relaxed);
        }
        let mut store = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        store.discrete.extend(packet.stages);
    }

    pub(crate) fn snapshot(&self) -> TracePacket {
        let store = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stages = Vec::with_capacity(store.discrete.len() + store.aggregated.len());
        stages.extend(store.discrete.iter().cloned());
        for ((role, target, name), entry) in &store.aggregated {
            stages.push(StageSpan {
                name: (*name).to_owned(),
                process: *role,
                target: target.clone(),
                start_ms: us_to_ms(entry.start_us),
                end_ms: us_to_ms(entry.end_us),
                total_ms: Some(us_to_ms(entry.total_us)),
                calls: Some(entry.calls),
            });
        }
        let mut packet = TracePacket {
            stages,
            counts: self.counts(),
            exited_us: None,
            omitted: self.omitted.load(Ordering::Relaxed),
        };
        packet.sort();
        packet
    }

    pub(crate) fn mark_launcher_exit(&self, at_us: u64) {
        self.launcher_exit_us.store(at_us, Ordering::Relaxed);
    }

    pub(crate) fn take_launcher_exit(&self) -> Option<u64> {
        let value = self.launcher_exit_us.swap(0, Ordering::Relaxed);
        (value > 0).then_some(value)
    }

    pub(crate) fn counts(&self) -> Counts {
        Counts {
            git_processes: self.git_processes.load(Ordering::Relaxed),
            config_loads: self.config_loads.load(Ordering::Relaxed),
            cargo_metadata_calls: self.cargo_metadata_calls.load(Ordering::Relaxed),
            rustc_version_calls: self.rustc_version_calls.load(Ordering::Relaxed),
            list_calls: self.list_calls.load(Ordering::Relaxed),
            worker_processes: self.worker_processes.load(Ordering::Relaxed),
            case_temp_dirs: self.case_temp_dirs.load(Ordering::Relaxed),
            poll_wakeups: self.poll_wakeups.load(Ordering::Relaxed),
            input_snapshots: self.input_snapshots.load(Ordering::Relaxed),
            child_processes: self.child_processes.load(Ordering::Relaxed),
            re_execs: self.re_execs.load(Ordering::Relaxed),
        }
    }

    fn add_counts(&self, c: &Counts) {
        self.git_processes
            .fetch_add(c.git_processes, Ordering::Relaxed);
        self.config_loads
            .fetch_add(c.config_loads, Ordering::Relaxed);
        self.cargo_metadata_calls
            .fetch_add(c.cargo_metadata_calls, Ordering::Relaxed);
        self.rustc_version_calls
            .fetch_add(c.rustc_version_calls, Ordering::Relaxed);
        self.list_calls.fetch_add(c.list_calls, Ordering::Relaxed);
        self.worker_processes
            .fetch_add(c.worker_processes, Ordering::Relaxed);
        self.case_temp_dirs
            .fetch_add(c.case_temp_dirs, Ordering::Relaxed);
        self.poll_wakeups
            .fetch_add(c.poll_wakeups, Ordering::Relaxed);
        self.input_snapshots
            .fetch_add(c.input_snapshots, Ordering::Relaxed);
        self.child_processes
            .fetch_add(c.child_processes, Ordering::Relaxed);
        self.re_execs.fetch_add(c.re_execs, Ordering::Relaxed);
    }

    pub(crate) fn inc_git_process(&self) {
        self.git_processes.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_config_load(&self) {
        self.config_loads.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_cargo_metadata(&self) {
        self.cargo_metadata_calls.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_rustc_version(&self) {
        self.rustc_version_calls.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_list_call(&self) {
        self.list_calls.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_worker_process(&self) {
        self.worker_processes.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_case_temp_dir(&self) {
        self.case_temp_dirs.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_poll_wakeup(&self) {
        self.poll_wakeups.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_input_snapshot(&self) {
        self.input_snapshots.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_child_process(&self) {
        self.child_processes.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn inc_re_exec(&self) {
        self.re_execs.fetch_add(1, Ordering::Relaxed);
    }
}

fn encode_role(role: ProcessRole) -> u8 {
    match role {
        ProcessRole::Starter => 0,
        ProcessRole::Coordinator => 1,
        ProcessRole::Worker => 2,
    }
}

fn decode_role(raw: u8) -> ProcessRole {
    match raw {
        1 => ProcessRole::Coordinator,
        2 => ProcessRole::Worker,
        _ => ProcessRole::Starter,
    }
}
