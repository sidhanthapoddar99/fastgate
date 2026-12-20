//! Per-process recorder for monotonic spans and counts of repeated work.

use super::types::{Counts, ProcessRole, StageSpan, TracePacket, us_to_ms};
use crate::sync::lock;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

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
    counts: Mutex<Counts>,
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
            counts: Mutex::default(),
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
        let store = lock(&self.spans);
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
        let mut store = lock(&self.spans);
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
        let dur = end_us.saturating_sub(start_us);
        self.push_total(name, target, (start_us, end_us), dur);
    }

    /// Folds `total_us` spent on `name` within work that ran over `span` into its row, as one call.
    pub(crate) fn push_total(
        &self,
        name: &'static str,
        target: Option<String>,
        (start_us, end_us): (u64, u64),
        dur: u64,
    ) {
        let role = self.role();
        let mut store = lock(&self.spans);
        let resolved_target = target.or_else(|| store.default_target.clone());
        let start = self.relative_us(start_us);
        let end = self.relative_us(end_us).max(start);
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
        self.count(|counts| counts.merge(&packet.counts));
        if packet.omitted {
            self.omitted.store(true, Ordering::Relaxed);
        }
        let mut store = lock(&self.spans);
        store.discrete.extend(packet.stages);
    }

    pub(crate) fn snapshot(&self) -> TracePacket {
        let counts = self.counts();
        let store = lock(&self.spans);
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
            counts,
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
        lock(&self.counts).clone()
    }

    /// Adds to the counts. No caller holds the spans meanwhile, so the two locks never meet.
    pub(crate) fn count(&self, add: impl FnOnce(&mut Counts)) {
        add(&mut lock(&self.counts));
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
