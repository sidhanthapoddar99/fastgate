//! What the foreground learns while a run goes on, kept in the run's one progress model: the plan
//! from the store, the queue's place for the run, and each target's and case's observation. Each
//! is written to the log as it happens, and drawn by the mode's own lines.

mod late;

use super::seen::Seen;
use super::{Line, Live, Mode, State, agent, log};
use crate::runview::model::{Model, Planned, Snapshot};
use crate::selection::step::Step;
use fastgate_base::progress::{Doing, Late, waits_for_room};
use fastgate_exec::process::{owned, room};
use fastgate_queue::store::Board;
use fastgate_status::wait::QueueWait;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What a start waits for that systemd holds up.
const SYSTEMD: (&str, &str) = (
    "systemd to start a scope",
    "it is busy, so this run goes on later",
);

/// What a run plans before it starts: its targets with what the store expects of them, and where
/// its log goes.
pub(crate) struct Plan {
    pub limits: super::RunLimits,
    /// The kinds of check that a run of more than tests takes, such as `lint and tests`. Only the
    /// tests are among its `targets`.
    pub kinds: Option<String>,
    pub targets: Vec<Planned>,
    /// What was selected and why, in one line.
    pub header: String,
    /// `None` when the log is off.
    pub log: Option<Result<log::Place, String>>,
    /// The colour theme the live view draws in.
    pub theme: Option<fastgate_tui::Scheme>,
}

/// The progress part of the frame's state.
#[derive(Debug, Default)]
pub(super) struct Progress {
    pub(super) limits: super::RunLimits,
    model: Option<Model>,
    kinds: Option<String>,
    /// When a command that begins again did so: its next selection takes its time from there.
    again: Option<Instant>,
    /// The estimate the run started with, once it was shown.
    start: Option<Snapshot>,
    log_open: bool,
    log_fault: Option<String>,
    /// The last observation, and when the log last took a progress line and the agent a line.
    pub(super) news: Option<Instant>,
    pub(super) logged: Option<Instant>,
    pub(super) printed: Option<Instant>,
    /// The live view's finished phases, in order: what was selected, and how long the run waited.
    pub(super) phases: Vec<fastgate_tui::run::Said>,
    theme: Option<fastgate_tui::Scheme>,
    /// Whether the writer has a file that shows the targets to the queue's readers, and whether a
    /// change waits for it.
    shares: bool,
    untold: bool,
    /// When the run was first seen waiting for the queue.
    queued_at: Option<Instant>,
    /// What of each target had gone on far over its usual time at the last look, and when that was.
    late: Vec<(String, Vec<Late>)>,
    looked: Option<Instant>,
    /// What was said of it, each once, until the live view's plain form takes it.
    pub(super) late_said: Vec<String>,
    /// Whether it was said that a start waits long for systemd.
    systemd_is_slow: bool,
    /// Set once someone stops the run, and what ran then.
    asked_to_stop: Option<Arc<AtomicBool>>,
    at_stop: Option<Vec<String>>,
}

impl Progress {
    #[cfg(test)]
    #[allow(dead_code, reason = "only the Linux-only test modules read it")]
    pub(super) fn model(&self) -> Option<&Model> {
        self.model.as_ref()
    }

    pub(super) fn log_fault(&self) -> Option<&str> {
        self.log_fault.as_deref()
    }

    /// What ran when the run was told to stop, as its report says it. What the stop ends is told
    /// here as ended, so the first look since then counts.
    pub(super) fn at_stop(&mut self, now: Instant) -> &[String] {
        let running = || self.model.as_ref().map(|model| model.still_running(now));
        self.at_stop
            .get_or_insert_with(|| running().unwrap_or_default())
    }

    /// Notes in the document of a stopped run what ran when it was told to stop, at the first
    /// error, which is the one that every view shows beside the verdict.
    pub(super) fn name_running(&mut self, doc: &mut Value) {
        let running = self.at_stop(Instant::now()).to_vec();
        let errors = doc["diagnostics"].as_array_mut().into_iter().flatten();
        if let Some(stopped) = { errors }.find(|d| d["severity"] == "error") {
            crate::frame::render::note_first(stopped, &running);
        }
    }

    /// The model now, once the run has planned.
    pub(super) fn snapshot(&self, now: Instant) -> Option<Snapshot> {
        self.model.as_ref().map(|m| m.snapshot(now))
    }

    /// What the run does now, for the writer's file, which is then up to date.
    pub(super) fn shown(&mut self) -> Option<Doing> {
        self.untold = false;
        let now = (Instant::now(), fastgate_base::time::now_ms());
        self.model.as_ref().map(|m| m.shown(now))
    }

    /// The live view's theme: the saved one, or violet.
    pub(super) fn scheme(&self) -> fastgate_tui::Scheme {
        self.theme.unwrap_or(fastgate_tui::Scheme::Violet)
    }

    /// The run document's progress numbers: the estimate it started with, its effective
    /// width, the CPU time over the run's wall time, and its waiting share,
    /// and its targets' phases summed.
    pub(super) fn describe(&self, doc: &mut Value, elapsed_ms: u64) {
        if let Some(start) = &self.start {
            doc["estimate"] = estimate(start);
        }
        if doc["targets"].is_array() {
            let (width, waiting) = run_busy(doc, elapsed_ms);
            doc["effective_width"] = json!(width);
            doc["waiting_share"] = json!(waiting);
            doc["phases"] = crate::runview::phases::of_run(&doc["targets"]);
        }
    }
}

/// The run's effective width, its targets' CPU time over its wall time, and its waiting share,
/// the time none of a target's processes ran over the targets' summed wall time. Each is unknown
/// when a target that ran lacks its part, because a sum without it would understate it. A split
/// target's parts run at once, so it has CPU time and no waiting time.
pub(super) fn run_busy(doc: &Value, elapsed_ms: u64) -> (Option<f64>, Option<f64>) {
    let mut kinds = crate::runview::costs::charged_kinds(doc).peekable();
    let by_kind = kinds.peek().is_some();
    let mut cpu: Option<f64> = kinds.map(|kind| kind["cpu_ms"].as_f64()).sum();
    let (mut waiting, mut wall) = (Some(0.0), 0.0);
    // Waiting time is always per target, even when CPU time is per kind.
    for t in crate::runview::rows(doc, "targets") {
        let Some(ran_ms) = t["wall_ms"].as_f64() else {
            return (None, None);
        };
        if ran_ms <= 0.0 || crate::runview::reused::idle_split(t) {
            continue;
        }
        if !by_kind || t["kind"] == Step::Test.word() {
            cpu = cpu.zip(t["cpu_ms"].as_f64()).map(|(sum, ms)| sum + ms);
        }
        waiting = waiting
            .zip(t["waiting_ms"].as_f64())
            .map(|(sum, ms)| sum + ms);
        wall += ran_ms;
    }
    if (!by_kind && wall <= 0.0) || elapsed_ms == 0 {
        return (None, None);
    }
    (
        cpu.map(|ms| round(ms / elapsed_ms as f64)),
        waiting
            .filter(|_| wall > 0.0)
            .map(|ms| ((ms / wall).min(1.0) * 100.0).round() / 100.0),
    )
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
    /// Whether a queue worker should send what its runner sees: a mode draws it, the log keeps it,
    /// or the queue's readers see it.
    pub(crate) fn observes(&self) -> bool {
        let state = self.lock();
        let p = &state.progress;
        let drawn = !matches!(self.mode, Mode::Usage | Mode::Json);
        p.model.is_some() && (drawn || p.log_open || p.shares)
    }

    pub(crate) fn limits(&self) -> super::RunLimits {
        self.lock().progress.limits
    }

    /// The run's plan: the model starts, and the log opens and takes its first lines.
    pub(crate) fn plan(&self, plan: Plan) {
        let now = Instant::now();
        let mut state = self.lock();
        let run_id = state.run_id.clone().unwrap_or_default();
        let p = &mut state.progress;
        if self.mode == Mode::Live {
            let took = now.saturating_duration_since(p.again.unwrap_or(self.started));
            p.phases.push(super::live::selected(
                plan.targets.len(),
                took,
                &plan.header,
            ));
            p.theme = plan.theme;
        }
        p.kinds = plan.kinds;
        p.limits = plan.limits;
        p.model = Some(Model::new(self.started, plan.targets));
        match plan.log {
            None => {}
            Some(Err(why)) => p.log_fault = Some(why),
            Some(Ok(place)) => match log::LogFile::open(place) {
                Ok(file) => {
                    p.log_open = true;
                    self.logging.store(true, Ordering::Relaxed);
                    self.enqueue(Line::OpenLog(Box::new(file)));
                    self.log(now, format!("fastgate run {run_id}: {}", plan.header));
                }
                Err(why) => p.log_fault = Some(why),
            },
        }
    }

    /// The command is to select its work again, because of `why`, and plans once more then. Its
    /// time goes on, and nothing of it runs until it has that plan.
    pub(crate) fn again(&self, why: &str) {
        let now = Instant::now();
        let mut state = self.lock();
        self.announce(&mut state, now);
        let p = &mut state.progress;
        admitted(p, now);
        p.again = Some(now);
        if let Some(model) = &mut p.model {
            model.halted();
        }
        match self.mode {
            Mode::Agent => {
                self.enqueue(Line::Out(format!("fastgate run: {why}")));
                p.printed = Some(now);
            }
            Mode::Live => p.phases.push(super::live::again(why)),
            _ => {}
        }
        self.log(now, why.to_owned());
    }

    /// The run is stopped once `asked` is set.
    pub(crate) fn stopped_by(&self, asked: Arc<AtomicBool>) {
        self.lock().progress.asked_to_stop = Some(asked);
    }

    /// The targets run one after another in one lease.
    pub(crate) fn serial(&self) {
        if let Some(model) = self.lock().progress.model.as_mut() {
            model.serial();
        }
    }

    /// Whether a queue wait is worth a read of the queue: a mode or the log shows it.
    pub(crate) fn reads_queue(&self) -> bool {
        let state = self.lock();
        state.progress.model.is_some()
            && (matches!(self.mode, Mode::Agent | Mode::Live) || state.progress.log_open)
    }

    /// Where the run waits now.
    pub(crate) fn queue(&self, wait: QueueWait) {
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

    /// The run waits for a build lane, as `why` says, before it joins the queue.
    pub(crate) fn lane(&self, why: &str) {
        self.waiting(&mut self.lock(), Instant::now(), ("a build lane", why));
    }

    /// The run waits long for systemd, before its worker can say so.
    pub(crate) fn systemd(&self) {
        self.systemd_is_slow(&mut self.lock(), Instant::now());
    }

    /// Said once, because each worker of the run tells it.
    fn systemd_is_slow(&self, state: &mut State, now: Instant) {
        if !std::mem::replace(&mut state.progress.systemd_is_slow, true) {
            self.waiting(state, now, SYSTEMD);
        }
    }

    /// The run as a whole waits for `what`, as `why` says.
    fn waiting(&self, state: &mut State, now: Instant, (what, why): (&str, &str)) {
        self.announce(state, now);
        match self.mode {
            Mode::Agent => {
                let line = format!("fastgate run: waiting for {what}: {why}");
                self.enqueue(Line::Out(line));
            }
            Mode::Live => state.progress.phases.push(super::live::waiting(what, why)),
            _ => {}
        }
        self.log(now, format!("waiting for {what}: {why}"));
    }

    /// One observation from the runner, here or in a queue worker.
    pub(crate) fn observe(&self, run_id: Option<&str>, seen: Seen) {
        let now = Instant::now();
        let mut state = self.lock();
        if state.progress.model.is_none() {
            return;
        }
        let asked = state.progress.asked_to_stop.as_ref();
        if owned::stopping() || asked.is_some_and(|asked| asked.load(Ordering::Relaxed)) {
            state.progress.at_stop(now);
        }
        // That a test still runs is no news: the look at the late ones says when it is.
        if !matches!(seen, Seen::Tests { .. }) {
            state.progress.news = Some(now);
        }
        if matches!(
            seen,
            Seen::Start { .. } | Seen::Waits { .. } | Seen::Case(_)
        ) {
            admitted(&mut state.progress, now);
        }
        match seen {
            Seen::Start { target, part } => {
                self.update(&mut state, |m| m.start(&target, now));
                self.announce(&mut state, now);
                self.log(now, format!("start {}", named(&target, part.as_deref())));
            }
            Seen::Build { target, active, .. } => {
                self.update(&mut state, |m| m.build(&target, active, now));
            }
            Seen::Unit { rung, name } => self.update(&mut state, |m| m.unit(&rung, &name)),
            Seen::Tool { why } => self.waiting(&mut state, now, ("a tool", &why)),
            Seen::Systemd => self.systemd_is_slow(&mut state, now),
            Seen::Around { target, part } => {
                let text = format!(
                    "around the first failure in {}",
                    named(&target, part.as_deref())
                );
                self.log(now, text);
            }
            Seen::Waits { target, part, why } => {
                self.update(&mut state, |m| m.waits(&target, &why));
                self.announce(&mut state, now);
                let who = named(&target, part.as_deref());
                self.log(now, waits_for_room(&who, &why));
            }
            Seen::Waited { target, part, room } => {
                self.update(&mut state, |m| m.waited(&target));
                let who = named(&target, part.as_deref());
                self.log(now, format!("{who}: {}", room::said(&room)));
            }
            Seen::End { target, status } => {
                self.update(&mut state, |m| m.end(&target, status.state(), now));
                self.log(now, format!("end {target}: {}", status.state().name()));
            }
            Seen::Step { name, passed } => {
                self.update(&mut state, |m| m.step(&name, passed, now));
            }
            Seen::Tests {
                target,
                part,
                tests,
            } => {
                if let Some(model) = &mut state.progress.model {
                    model.tests((&target, part.as_deref()), tests, now);
                }
            }
            Seen::Case(case) => {
                if let Some(origin) = &mut state.origin {
                    origin.ended.saw(&case, fastgate_base::time::now_ms());
                }
                let failed = case.outcome.failed();
                self.update(&mut state, |m| m.case(&case.target, failed, now));
                self.announce(&mut state, now);
                self.log(now, agent::case_line(&case));
                if let Some(failure) = case.failure {
                    for line in agent::logged_failure(&failure) {
                        self.log(now, line);
                    }
                    self.first_failure(&mut state, run_id, case.part.as_deref(), failure);
                }
            }
        }
    }

    /// `f` says whether a target's or a step's state changed, which the queue's readers see too.
    fn update(&self, state: &mut State, f: impl FnOnce(&mut Model) -> bool) {
        let changed = state.progress.model.as_mut().is_some_and(f);
        if changed && state.progress.shares && !state.progress.untold {
            state.progress.untold = self.enqueue(Line::Targets);
        }
    }

    /// From now on the writer keeps `board` at what the run does.
    pub(crate) fn share(&self, board: Board) {
        let mut state = self.lock();
        if state.progress.model.is_some() {
            state.progress.shares = self.enqueue(Line::Board(board));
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
        let line = agent::start_line(
            state.progress.kinds.as_deref(),
            &snap,
            state.progress.limits,
        );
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
        if !self.logging.load(Ordering::Relaxed) {
            return;
        }
        self.enqueue(Line::Log(log::stamped(
            now.saturating_duration_since(self.started),
            &text,
        )));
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
    let mut lines = late::look(p, mode, started, now);
    let Some(model) = p.model.as_ref() else {
        return lines;
    };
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
