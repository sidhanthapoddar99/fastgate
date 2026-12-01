//! What the foreground learns while a run goes on, kept in the run's one progress model: the plan
//! from the store, the queue's place for the run, and each target's and case's observation. Each
//! is written to the log as it happens, and drawn by the mode's own lines.

use super::seen::Seen;
use super::{Line, Live, Mode, State, agent, log};
use crate::runview::model::{Model, Planned, Snapshot};
use fast_gate_status::wait::QueueWait;
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::time::{Duration, Instant};

/// A person's terminal gets a count line after this many cases, as before the model.
const COUNT_EVERY: usize = 200;

/// What a run plans before it starts: its targets with what the store expects of them, and where
/// its log goes.
pub struct Plan {
    pub targets: Vec<Planned>,
    /// What was selected and why, in one line.
    pub header: String,
    /// `None` when the log is off.
    pub log: Option<Result<log::Place, String>>,
    /// The colour theme the live view draws in.
    pub theme: Option<fast_gate_tui::Scheme>,
}

/// The progress part of the frame's state.
#[derive(Debug, Default)]
pub(super) struct Progress {
    model: Option<Model>,
    /// The estimate the run started with, once it was shown.
    start: Option<Snapshot>,
    log_open: bool,
    log_fault: Option<String>,
    /// The last observation, and when the log last took a progress line and the agent a line.
    pub(super) news: Option<Instant>,
    pub(super) logged: Option<Instant>,
    pub(super) printed: Option<Instant>,
    cases: usize,
    terminal_lines: bool,
    /// The live view's finished phases, in order: what was selected, and how long the run waited.
    pub(super) phases: Vec<fast_gate_tui::run::Said>,
    theme: Option<fast_gate_tui::Scheme>,
    /// When the run was first seen waiting for the queue.
    queued_at: Option<Instant>,
}

impl Progress {
    #[cfg(test)]
    pub(super) fn model(&self) -> Option<&Model> {
        self.model.as_ref()
    }

    pub(super) fn log_fault(&self) -> Option<&str> {
        self.log_fault.as_deref()
    }

    /// The model now, once the run has planned.
    pub(super) fn snapshot(&self, now: Instant) -> Option<Snapshot> {
        self.model.as_ref().map(|m| m.snapshot(now))
    }

    /// The live view's theme: the saved one, or violet.
    pub(super) fn scheme(&self) -> fast_gate_tui::Scheme {
        self.theme.unwrap_or(fast_gate_tui::Scheme::Violet)
    }

    /// The run document's progress numbers: the estimate it started with, and from its targets'
    /// cgroups its effective width, the CPU time over the run's wall time, and its waiting share.
    pub(super) fn describe(&self, doc: &mut Value, elapsed_ms: u64) {
        if let Some(start) = &self.start {
            doc["estimate"] = estimate(start);
        }
        if doc["targets"].is_array() {
            let (width, waiting) = run_busy(doc, elapsed_ms);
            doc["effective_width"] = json!(width);
            doc["waiting_share"] = json!(waiting);
        }
    }
}

/// The run's effective width, its targets' CPU time over its wall time, and its waiting share,
/// the time none of a target's processes ran over the targets' summed wall time. Each is unknown
/// when a target that ran, one with wall time that the cache did not serve, lacks its part,
/// because a sum without it would understate it; a split target's parts run at once, so it has
/// CPU time but no waiting time.
pub(super) fn run_busy(doc: &Value, elapsed_ms: u64) -> (Option<f64>, Option<f64>) {
    let (mut cpu, mut waiting, mut wall) = (Some(0.0), Some(0.0), 0.0);
    for t in doc["targets"].as_array().into_iter().flatten() {
        let Some(ran_ms) = t["wall_ms"].as_f64() else {
            return (None, None);
        };
        if ran_ms <= 0.0 || reused(doc, t) {
            continue;
        }
        cpu = cpu.zip(t["cpu_ms"].as_f64()).map(|(sum, ms)| sum + ms);
        waiting = waiting
            .zip(t["waiting_ms"].as_f64())
            .map(|(sum, ms)| sum + ms);
        wall += ran_ms;
    }
    if wall <= 0.0 || elapsed_ms == 0 {
        return (None, None);
    }
    (
        cpu.map(|ms| round(ms / elapsed_ms as f64)),
        waiting.map(|ms| ((ms / wall).min(1.0) * 100.0).round() / 100.0),
    )
}

/// A target whose result came from the cache ran nothing to measure.
pub(super) fn reused(doc: &Value, target: &Value) -> bool {
    doc["cache"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|note| note["target"] == target["name"] && note["decision"] == "hit")
}

fn round(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The estimate as the document keeps it: the targets, the cases expected, the time expected and
/// any queue wait, each `null` when it was unknown.
fn estimate(start: &Snapshot) -> Value {
    json!({
        "targets": start.targets_total,
        "cases": start.cases.expected,
        "time_ms": start.left_ms,
        "finish_ms": start.finish_ms,
        "queue": start.queue,
    })
}

impl Live {
    /// The run's plan: the model starts, and the log opens and takes its first lines.
    pub fn plan(&self, plan: Plan) {
        let now = Instant::now();
        let mut state = self.lock();
        let run_id = state.run_id.clone().unwrap_or_default();
        let p = &mut state.progress;
        if self.mode == Mode::Live {
            let took = now.saturating_duration_since(self.started);
            p.phases.push(super::live::selected(
                plan.targets.len(),
                took,
                &plan.header,
            ));
            p.theme = plan.theme;
        }
        p.model = Some(Model::new(self.started, plan.targets));
        p.terminal_lines = self.mode == Mode::Text && std::io::stderr().is_terminal();
        match plan.log {
            None => {}
            Some(Err(why)) => p.log_fault = Some(why),
            Some(Ok(place)) => match log::LogFile::open(place) {
                Ok(file) => {
                    p.log_open = true;
                    self.logging
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    self.enqueue(Line::OpenLog(Box::new(file)));
                    self.log(now, format!("fast-gate run {run_id}: {}", plan.header));
                }
                Err(why) => p.log_fault = Some(why),
            },
        }
    }

    /// The targets run one after another in one lease.
    pub fn serial(&self) {
        if let Some(model) = self.lock().progress.model.as_mut() {
            model.serial();
        }
    }

    /// Whether a queue wait is worth a read of the queue: a mode or the log shows it.
    pub fn reads_queue(&self) -> bool {
        let state = self.lock();
        state.progress.model.is_some()
            && (matches!(self.mode, Mode::Agent | Mode::Live) || state.progress.log_open)
    }

    /// Where the run waits now.
    pub fn queue(&self, wait: QueueWait) {
        let now = Instant::now();
        let mut state = self.lock();
        let Some(model) = state.progress.model.as_mut() else {
            return;
        };
        if model.started() {
            return;
        }
        let changed = model.wait() != Some(&wait);
        model.waiting(Some(wait), now);
        if self.mode == Mode::Live {
            state.progress.queued_at.get_or_insert(now);
        }
        let Some(model) = state.progress.model.as_ref() else {
            return;
        };
        if changed {
            let text = agent::queue_text(model, now);
            self.log(now, text);
        }
        self.announce(&mut state, now);
    }

    /// One observation from the runner, here or in a queue worker.
    pub fn observe(&self, run_id: Option<&str>, seen: Seen) {
        let now = Instant::now();
        let mut state = self.lock();
        if state.progress.model.is_none() {
            return;
        }
        state.progress.news = Some(now);
        if matches!(seen, Seen::Start { .. } | Seen::Case(_)) {
            admitted(&mut state.progress, now);
        }
        match seen {
            Seen::Start { target, part } => {
                self.update(&mut state, |m| m.start(&target, now));
                self.announce(&mut state, now);
                self.log(now, format!("start {}", named(&target, part.as_deref())));
                self.terminal(
                    &state,
                    format!("run  {}", part.as_deref().unwrap_or(&target)),
                );
            }
            Seen::Around { target, part } => {
                let text = format!(
                    "around the first failure in {}",
                    named(&target, part.as_deref())
                );
                self.log(now, text.clone());
                self.terminal(&state, text);
            }
            Seen::End { target, status } => {
                self.update(&mut state, |m| m.end(&target, status.state(), now));
                self.log(now, format!("end {target}: {}", status.state().name()));
            }
            Seen::Case(case) => {
                let failed = case.outcome.failed();
                self.update(&mut state, |m| m.case(&case.target, failed, now));
                self.announce(&mut state, now);
                self.log(now, agent::case_line(&case));
                if let Some(failure) = case.failure {
                    for line in agent::failure_block(&failure) {
                        self.log(now, line);
                    }
                    self.first_failure(&mut state, run_id, case.part.as_deref(), failure);
                }
                state.progress.cases += 1;
                if state.progress.cases.is_multiple_of(COUNT_EVERY) {
                    let snap = self.snapshot(&state, now);
                    self.terminal(
                        &state,
                        format!(
                            "     {} cases ended, {} failed",
                            snap.cases.done, snap.cases.failed
                        ),
                    );
                }
            }
        }
    }

    fn update(&self, state: &mut State, f: impl FnOnce(&mut Model)) {
        if let Some(model) = state.progress.model.as_mut() {
            f(model);
        }
    }

    fn snapshot(&self, state: &State, now: Instant) -> Snapshot {
        state
            .progress
            .model
            .as_ref()
            .expect("a planned run")
            .snapshot(now)
    }

    /// The run's first news shows its estimate once: the agent's start line, and the log's.
    fn announce(&self, state: &mut State, now: Instant) {
        if state.progress.start.is_some() || state.progress.model.is_none() {
            return;
        }
        let snap = self.snapshot(state, now);
        let line = agent::start_line(&snap);
        if self.mode == Mode::Agent {
            state.progress.printed = Some(now);
            self.enqueue(Line::Out(line.clone()));
        }
        self.log(now, line);
        state.progress.start = Some(snap);
    }

    /// A run that ends before any news still shows the estimate it had.
    pub(super) fn announce_late(&self) {
        let mut state = self.lock();
        let has_targets = state
            .progress
            .model
            .as_ref()
            .is_some_and(|m| m.snapshot(self.started).targets_total > 0);
        if has_targets {
            self.announce(&mut state, Instant::now());
        }
    }

    pub(super) fn log(&self, now: Instant, text: String) {
        if !self.logging.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        self.enqueue(Line::Log(log::stamped(
            now.saturating_duration_since(self.started),
            &text,
        )));
    }

    fn terminal(&self, state: &State, text: String) {
        if state.progress.terminal_lines {
            self.enqueue(Line::Text(format!("{text}\n")));
        }
    }
}

/// The run's first target started: a run that waited for the queue shows how long it waited.
fn admitted(p: &mut Progress, now: Instant) {
    if p.model.as_ref().is_some_and(Model::started) {
        return;
    }
    if let Some(at) = p.queued_at.take() {
        p.phases
            .push(super::live::waited(now.saturating_duration_since(at)));
    }
}

/// `target`, or `target part` for one part of it.
fn named(target: &str, part: Option<&str>) -> String {
    part.map_or_else(|| target.to_owned(), |part| format!("{target} {part}"))
}

/// A line the writer adds on its own clock: the log's progress at most once a second while news
/// comes, and the agent's heartbeat after a minute with no line.
pub(super) fn tick(state: &mut State, mode: Mode, started: Instant, now: Instant) -> Vec<Line> {
    const HEARTBEAT: Duration = Duration::from_secs(60);
    const PROGRESS: Duration = Duration::from_secs(1);
    let p = &mut state.progress;
    let Some(model) = p.model.as_ref() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at));
    let news_since_log = match (p.news, p.logged) {
        (Some(news), Some(logged)) => news > logged,
        (Some(_), None) => true,
        _ => false,
    };
    let due = since(p.logged).is_none_or(|d| d >= PROGRESS);
    let quiet_too_long = since(p.logged).is_none_or(|d| d >= HEARTBEAT);
    if p.log_open && p.start.is_some() && due && (news_since_log || quiet_too_long) {
        let text = agent::progress_line(&model.snapshot(now));
        lines.push(Line::Log(log::stamped(
            now.saturating_duration_since(started),
            &text,
        )));
        p.logged = Some(now);
    }
    if mode == Mode::Agent && since(p.printed).is_some_and(|d| d >= HEARTBEAT) {
        lines.push(Line::Out(agent::heartbeat(&model.snapshot(now))));
        p.printed = Some(now);
    }
    lines
}

impl Live {
    /// Whether a queue worker should send what its runner sees: a mode draws it, or the log
    /// keeps it.
    pub fn observes(&self) -> bool {
        let state = self.lock();
        state.progress.model.is_some()
            && (!matches!(self.mode, Mode::Quiet | Mode::Json) || state.progress.log_open)
    }
}
