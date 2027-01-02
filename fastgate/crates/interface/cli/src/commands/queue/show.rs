//! `fastgate queue` and `fastgate queue why`: the queue as it stands, and why a run waits.

use super::observe;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_base::format::{bytes, duration};
use fastgate_base::progress::{Target, runs_long, waits_for_room};
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::view::{Containment, Running, Snapshot, Waiting};
use serde::Serialize;
use std::fmt::Write;

mod uses;

/// The queue as it stands; the machine alone when there is no queue yet.
struct View {
    snap: Snapshot,
    warnings: Vec<Diagnostic>,
    reserve: serde_json::Value,
    cache: Option<fastgate_queue::builds::Usage>,
}

fn snapshot(explain: bool) -> Result<View, Failure> {
    let (queue, limits, warnings, reserve, ram) = observe()?;
    let snap = match &queue {
        Some(q) if explain => q.explain()?,
        Some(q) => q.snapshot()?,
        None => Snapshot::idle(&limits)?,
    };
    let cache = if explain || fastgate_queue::builds::NOT_OFFERED.is_some() {
        None
    } else {
        let mut usage = queue.as_ref().map_or_else(
            || Some(Default::default()),
            |q| fastgate_queue::builds::usage(&q.store).ok(),
        );
        if let Some(value) = &mut usage {
            value.effective_bytes = super::ram_budget(&ram, || Ok(snap.machine.memory_total))
                .ok()
                .map(|b| b.bytes());
        }
        usage
    };
    Ok(View {
        snap,
        warnings,
        reserve,
        cache,
    })
}

pub(crate) fn list() -> Result<Outcome, Failure> {
    let View {
        snap,
        warnings: mut diagnostics,
        reserve,
        cache,
    } = snapshot(false)?;
    diagnostics.extend(snap.damaged.iter().map(|x| damaged(&x.run, &x.why)));
    let mut shown = text(&snap);
    let _ = writeln!(
        shown,
        "Reserve  {}",
        reserve["source"].as_str().unwrap_or_default()
    );
    if let Some(usage) = cache {
        let _ = writeln!(shown, "{}", usage.describe());
    }
    let mut out = Outcome::new()
        .text(shown)
        .field("reserve", reserve)
        .diagnostics(diagnostics);
    if let Some(usage) = cache {
        out = out.field("ram_cache", usage);
    }
    if !snap.waiting.is_empty() {
        out = out.next("fastgate queue why");
    }
    Ok(queue_field(out, &snap))
}

fn queue_field(out: Outcome, snap: &Snapshot) -> Outcome {
    let mut out = out.field("queue", snap);
    if snap.measured_busy.is_none()
        && let Some(queue) = out.field_mut("queue")
    {
        queue["machine"]["busy_threads"] = serde_json::Value::Null;
    }
    out
}

/// How `fastgate queue` names the backend a new run would use.
fn containment(containment: Containment) -> &'static str {
    match containment {
        Containment::Systemd => "systemd user scopes",
        Containment::ProcessGroup => "process groups (no systemd user scope)",
        Containment::JobObject => {
            "Windows Job Objects (memory capped on commit, tree killed as one)"
        }
        Containment::Session => {
            "macOS sessions and process groups (memory budget policed, escapes tracked)"
        }
    }
}

fn text(s: &Snapshot) -> String {
    let m = &s.machine;
    let b = &s.budget;
    let mut out = format!(
        "machine: {} threads, {}; {} ({} available)\n\
         budget: {} threads and {}; the reserve keeps {} threads and {} free; floor {}\n",
        m.threads,
        uses::busy(s.measured_busy),
        bytes(m.memory_total),
        bytes(m.memory_available),
        b.threads,
        bytes(b.memory),
        b.reserve_threads,
        bytes(b.reserve_memory),
        bytes(b.floor),
    );
    let _ = writeln!(out, "process containment: {}", containment(s.containment));
    let _ = writeln!(out, "threads of all runs: {}", uses::threads(&s.thread_use));
    let _ = writeln!(out, "memory of all runs: {}", uses::memory(&s.memory_use));
    if s.running.is_empty() && s.waiting.is_empty() && s.damaged.is_empty() {
        out.push_str("\nnothing runs or waits\n");
    }
    if !s.running.is_empty() {
        let _ = writeln!(out, "\nrunning ({}):", s.running.len());
        for r in &s.running {
            out.push_str(&running_line(r));
            out.push_str(&use_lines(r));
        }
    }
    if !s.waiting.is_empty() {
        let _ = writeln!(out, "\nwaiting ({}):", s.waiting.len());
        for w in &s.waiting {
            out.push_str(&waiting_line(w));
        }
    }
    out
}

/// What each target of the run says that it waits for, and what of them has gone on far over its
/// usual time.
fn holds(r: &Running) -> impl Iterator<Item = String> + '_ {
    let targets = r.targets.as_deref().unwrap_or_default();
    let waits = |t: &Target| Some(waits_for_room(&t.label(), t.waits.as_ref()?));
    let waits = targets.iter().filter_map(waits);
    waits.chain(runs_long(targets, now_ms(), duration))
}

fn cores(pid: u32) -> String {
    match fastgate_queue::machine::process_cores(pid) {
        Some((n, of)) if n < of => format!(", may use {n} of {of} cores"),
        _ => String::new(),
    }
}

/// What set the number of threads at the start, as a sentence of its own, when something held the
/// run back then: memory, or threads that others had. A run whose tools asked for no more got all
/// it wanted.
fn start_reason(r: &Running) -> String {
    r.start_reason
        .as_ref()
        .filter(|_| r.start.is_none_or(|start| start.held_back()))
        .map(|why| format!(". {why}"))
        .unwrap_or_default()
}

/// What the run may use and does use. A claim, such as on a run's outputs, has nothing of its own.
fn use_lines(r: &Running) -> String {
    if r.claim {
        return String::new();
    }
    let mut lines = format!(
        "    threads: {}\n    memory: {}\n",
        uses::threads(&r.thread_use),
        uses::memory(&r.memory_use)
    );
    if let Some(note) = r.thread_sharing.words() {
        let _ = writeln!(lines, "    {note}");
    }
    lines
}

/// Names the fastgate of a run when it is older than this one, because not every version can say so
/// of itself.
fn older(version: Option<&str>) -> String {
    fastgate_base::version::older_run(version, crate::version::shown())
        .map(|said| format!(", {said}"))
        .unwrap_or_default()
}

fn running_line(r: &Running) -> String {
    let allowed = cores(r.pid);
    let orphan = if r.holder_alive {
        ""
    } else {
        ", its starter gone"
    };
    let uncertainty: String = [&r.group_uncertainty, &r.launch_uncertainty]
        .into_iter()
        .flatten()
        .map(|why| format!(", {why}"))
        .collect();
    let holds: String = holds(r).map(|why| format!(", {why}")).collect();
    format!(
        "  {}  {}  {}  {} ({}){allowed}  for {}, started by {}{}{orphan}{uncertainty}{holds}{}\n",
        r.run,
        r.project,
        folder(&r.worktree),
        r.target,
        r.class.name(),
        duration(r.running_ms),
        r.started_by.label(),
        older(r.fastgate.as_deref()),
        start_reason(r),
    )
}

/// What it waits for in the one word every view has for that: ` for memory`. Empty where its own
/// reason says it alone.
fn waits_for(w: &Waiting) -> String {
    let kind = w.reason.as_ref().and_then(fastgate_status::wait::kind);
    let word = kind.as_deref().and_then(fastgate_status::wait::for_what);
    word.map(|word| format!(" {word}")).unwrap_or_default()
}

fn waiting_reason(w: &Waiting) -> std::borrow::Cow<'_, str> {
    if w.service_bytes == 0 {
        return std::borrow::Cow::Borrowed(&w.why);
    }
    let split = fastgate_status::wait::memory_text(w.memory, w.service_bytes);
    format!("needs {split} · {}", w.why).into()
}

fn waiting_line(w: &Waiting) -> String {
    let allowed = cores(w.pid);
    let place = if w.place > 0 {
        format!("{}.", w.place)
    } else {
        "-".into()
    };
    let eta = w
        .estimate_ms
        .map(|e| format!(" (about {} more)", duration(e)))
        .unwrap_or_default();
    format!(
        "  {place} {}  {}  {}  {} ({})  waited {}{}{eta}{allowed}, started by {}{}: {}\n",
        w.run,
        w.project,
        folder(&w.worktree),
        w.target,
        w.class.name(),
        duration(w.waited_ms),
        waits_for(w),
        w.started_by.label(),
        older(w.fastgate.as_deref()),
        waiting_reason(w)
    )
}

/// A worktree by its folder's name, which tells a project's worktrees apart; the JSON has the
/// whole path.
fn folder(worktree: &std::path::Path) -> std::borrow::Cow<'_, str> {
    worktree
        .file_name()
        .map_or_else(|| worktree.to_string_lossy(), |n| n.to_string_lossy())
}

/// What `queue why` says about one run.
#[derive(Debug, Serialize)]
struct Why<'a> {
    run: &'a RunId,
    state: &'static str,
    /// The runs ahead of it, in order.
    ahead: Vec<&'a RunId>,
    waiting: Option<&'a Waiting>,
    running: Option<&'a Running>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_start_block: Option<String>,
}

pub(crate) fn why(m: &ArgMatches) -> Result<Outcome, Failure> {
    let View {
        snap, mut warnings, ..
    } = snapshot(true)?;
    let wanted = match m.get_one::<String>("run") {
        Some(r) => Some(RunId::new(r)?),
        None => None,
    };
    if wanted.is_none() {
        warnings.extend(
            snap.damaged
                .iter()
                .map(|entry| damaged(&entry.run, &entry.why)),
        );
    }
    let whys: Vec<Why> = match &wanted {
        Some(run) => vec![one(&snap, run)?],
        None => snap
            .waiting
            .iter()
            .map(|w| &w.run)
            .chain(
                snap.running
                    .iter()
                    .filter(|r| r.waiting_to_start || r.cleanup_pending)
                    .map(|r| &r.run),
            )
            .map(|run| one(&snap, run))
            .collect::<Result<_, _>>()?,
    };
    let mut text = String::new();
    for w in &whys {
        text.push_str(&why_text(w));
    }
    if whys.is_empty() && snap.damaged.is_empty() {
        text.push_str("nothing waits in the queue\n");
    }
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("why", &whys)
        .next(
            if whys
                .iter()
                .any(|w| w.running.is_some_and(|r| r.cleanup_pending))
            {
                "fastgate resources gc"
            } else {
                "fastgate queue"
            },
        ))
}

fn one<'a>(snap: &'a Snapshot, run: &'a RunId) -> Result<Why<'a>, Failure> {
    if let Some(fault) = snap.damaged.iter().find(|d| d.run == run.as_str()) {
        return Err(damaged(&fault.run, &fault.why).into());
    }
    if let Some(r) = snap.running.iter().find(|r| &r.run == run) {
        return Ok(Why {
            run,
            state: if r.waiting_to_start {
                "waiting"
            } else {
                "running"
            },
            ahead: vec![],
            waiting: None,
            running: Some(r),
            memory_start_block: snap.memory_start_block(),
        });
    }
    let Some(w) = snap.waiting.iter().find(|w| &w.run == run) else {
        return Err(Diagnostic::error(
            &code::NO_SUCH_RUN,
            format!("no run in the queue has the ID `{run}`"),
        )
        .into());
    };
    let ahead = w.ahead.iter().collect();
    Ok(Why {
        run,
        state: "waiting",
        ahead,
        waiting: Some(w),
        running: None,
        memory_start_block: None,
    })
}

fn damaged(run: &str, reason: &str) -> Diagnostic {
    Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("run {run} is unreadable: {reason}"),
    )
}

fn memory_why(w: &Why, wait: &Waiting, detail: &fastgate_schedule::schedule::MemoryWait) -> String {
    let mut out = if let Some(reason) = &wait.reason {
        let free = match reason {
            fastgate_schedule::schedule::Reason::Memory { free, .. } => Some(*free),
            _ => None,
        };
        format!(
            "run {} waits for memory at place {}. {}\n\n",
            w.run,
            wait.place,
            detail.sentence(free)
        )
    } else {
        format!("run {} can start at its next check\n\n", w.run)
    };
    for line in detail.lines() {
        let _ = writeln!(out, "{line}");
    }
    for run in &w.ahead {
        let _ = writeln!(out, "Ahead in queue  {run}");
    }
    if let Some(ms) = wait.estimate_ms {
        let _ = writeln!(out, "Earliest start in about {}", duration(ms));
    }
    out
}

fn why_text(w: &Why) -> String {
    if let Some(r) = w.running {
        if r.cleanup_pending {
            return format!(
                "run {} ended and still holds {} for services. Retry cleanup with fastgate resources gc\n",
                w.run,
                bytes(r.memory)
            );
        }
        let mut text = format!(
            "run {} {}: {} threads and {}, for {}",
            w.run,
            if r.waiting_to_start {
                "waits for resources before starting, holding its grant"
            } else {
                "runs"
            },
            r.threads,
            bytes(r.memory),
            duration(r.running_ms)
        );
        if let Some(why) = r.thread_use.held_back() {
            let _ = write!(text, "; held back by {}", why.words());
        }
        for why in holds(r) {
            let _ = write!(text, "; {why}");
        }
        if let Some(why) = &r.disk_start_block {
            let who = match r.waiting_to_start {
                true => "new work must wait",
                false => "it goes on, and no new run starts",
            };
            let _ = write!(text, "; {who}: {why}");
        }
        if let Some(why) = &w.memory_start_block {
            let _ = write!(text, "; new work must wait: {why}");
        }
        if let Some(why) = &r.launch_uncertainty {
            let _ = write!(text, "; {why}");
        }
        text.push_str(&start_reason(r));
        text.push('\n');
        return text;
    }
    let Some(wait) = w.waiting else {
        return String::new();
    };
    if let Some(detail) = &wait.memory_detail {
        return memory_why(w, wait, detail);
    }
    let mut out = format!("run {} waits", w.run);
    if wait.place > 0 {
        let _ = write!(out, " at place {}", wait.place);
    }
    let _ = write!(out, "{}: {}", waits_for(wait), waiting_reason(wait));
    if !w.ahead.is_empty() {
        let names: Vec<String> = w.ahead.iter().map(ToString::to_string).collect();
        let _ = write!(out, "; ahead of it: {}", names.join(", "));
    }
    if !wait.holding.is_empty() {
        let names: Vec<_> = wait.holding.iter().map(ToString::to_string).collect();
        let _ = write!(out, " · related grants {}", names.join(", "));
    }
    if let Some(e) = wait.estimate_ms {
        let _ = write!(out, "; about {} more", duration(e));
    }
    out.push('\n');
    out
}

#[cfg(all(test, target_os = "linux"))]
mod profiles;

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::allowance::{HeldBack, MemoryUse, ThreadUse};
    use fastgate_base::progress::Late;
    use fastgate_base::starter::Starter;
    use fastgate_schedule::model::Start;
    use fastgate_schedule::{Class, Priority};

    #[test]
    fn overlapping_run_limits_do_not_raise_the_machine_budget() {
        let machine = fastgate_schedule::model::Machine::fixed(32, 64 << 30, 64 << 30);
        let mut budget = fastgate_schedule::Limits::test_defaults()
            .budget(&machine)
            .unwrap();
        budget.threads = 32;
        for (widths, total) in [(&[32, 15][..], 47), (&[15, 8, 8, 9, 1][..], 41)] {
            let rows: Vec<_> = widths
                .iter()
                .map(|&threads| Running {
                    threads,
                    ..running(0)
                })
                .collect();
            let (all, _) = fastgate_queue::view::of_all(&budget, &rows);
            assert_eq!((all.maximum, all.allowed_now), (32, total));
            let words = uses::threads(&all);
            assert!(
                words.contains(&format!("32 budget, {total} in run limits, busy unknown")),
                "{words}"
            );
            assert!(words.contains(&format!("{} above the budget", total - 32)));
        }
    }

    #[test]
    fn the_machine_in_text_and_json_needs_a_real_reading() {
        let mut snap = Snapshot::idle(&fastgate_schedule::Limits::test_defaults()).unwrap();
        snap.measured_busy = None;
        assert!(text(&snap).contains("threads, busy unknown;"));
        let mut out = queue_field(Outcome::new(), &snap);
        assert_eq!(
            out.field_mut("queue").unwrap()["machine"].get("busy_threads"),
            Some(&serde_json::Value::Null)
        );
    }

    fn running(running_ms: u64) -> Running {
        Running {
            run: RunId::new("run-a").expect("id"),
            project: "p".into(),
            worktree: "/w/slot-1".into(),
            target: "api".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            started_by: Starter::Person,
            fastgate: None,
            threads: 4,
            threads_max: 4,
            start: None,
            start_reason: None,
            memory: 3 << 29,
            memory_now: None,
            cpu_threads: None,
            thread_sharing: Default::default(),
            thread_use: ThreadUse {
                maximum: 4,
                allowed_now: 4,
                ..ThreadUse::default()
            },
            memory_use: MemoryUse {
                maximum: 3 << 29,
                allowed_now: 3 << 29,
                in_use: None,
            },
            spent: None,
            allowed: Vec::new(),
            running_ms,
            pid: 0,
            holder_alive: true,
            machine_charge: true,
            waiting_to_start: false,
            cleanup_pending: false,
            parent_project: None,
            claim: false,
            targets: None,
            steps: Vec::new(),
            group_uncertainty: None,
            launch_uncertainty: None,
            disk_start_block: None,
        }
    }

    fn waiting(waited_ms: u64, estimate_ms: Option<u64>) -> Waiting {
        Waiting {
            memory_detail: None,
            pid: 0,
            run: RunId::new("run-b").expect("id"),
            project: "p".into(),
            worktree: "/w/slot-2".into(),
            target: "web".into(),
            class: Class::Edit,
            priority: Priority::Normal,
            started_by: Starter::Person,
            fastgate: None,
            threads_min: 1,
            threads_max: 2,
            memory: 1 << 30,
            service_bytes: 0,
            waited_ms,
            place: 1,
            reason: None,
            why: "it needs 2 threads".into(),
            expected_ms: None,
            ahead: Vec::new(),
            holding: Vec::new(),
            estimate_ms,
        }
    }

    /// What `queue why` says of a run that goes on.
    fn why_runs(r: &Running) -> String {
        why_text(&Why {
            run: &r.run,
            state: "running",
            ahead: vec![],
            waiting: None,
            running: Some(r),
            memory_start_block: None,
        })
    }

    #[test]
    fn what_held_a_run_back_at_its_start_is_a_sentence_of_its_own_in_both_commands() {
        let mut r = running(4_200);
        let reason = "Started on 3 of the 8 requested.";
        r.start = Some(Start::Threads {
            available: 3,
            asked: 8,
        });
        r.start_reason = Some(reason.into());
        let line = running_line(&r);
        assert!(
            line.ends_with(&format!("started by you. {reason}\n")),
            "{line}"
        );
        let why = why_runs(&r);
        assert!(why.ends_with(&format!("for 4.2s. {reason}\n")), "{why}");
        // Its tools asked for no more, so nothing held it back.
        r.start = Some(Start::Tools { threads: 4 });
        r.start_reason = Some("At start, its tools asked for 4 threads.".into());
        assert!(running_line(&r).ends_with("started by you\n"));
        assert!(why_runs(&r).ends_with("for 4.2s\n"));
    }

    #[test]
    fn a_run_of_an_older_fastgate_than_this_one_is_named_with_its_version() {
        let (mut r, mut w) = (running(4_200), waiting(1_000, None));
        let said = ", started by you, with the older fastgate 0.0.1";
        (r.fastgate, w.fastgate) = (Some("0.0.1".into()), Some("0.0.1".into()));
        assert!(running_line(&r).ends_with(&format!("{said}\n")));
        assert!(waiting_line(&w).contains(&format!("{said}: it needs")));
        for other in [Some(crate::version::shown().to_owned()), None] {
            (r.fastgate, w.fastgate) = (other.clone(), other);
            let lines = running_line(&r) + &waiting_line(&w);
            assert!(!lines.contains("fastgate"), "{lines}");
        }
    }

    #[test]
    fn a_run_shows_what_it_may_use_and_why_not_more() {
        let mut r = running(4_200);
        r.thread_use = ThreadUse {
            maximum: 28,
            allowed_now: 16,
            busy: Some(11.4),
            used: Some(0.71),
            held_back_by: Some(HeldBack::Memory),
        };
        let said = "    threads: 28 maximum, 16 allowed now, 11.4 busy, 71% used, held back by memory\n    \
                    memory: 1.5 GiB maximum, 1.5 GiB allowed now, use unknown\n";
        assert_eq!(use_lines(&r), said);
        r.thread_sharing.returned = 4;
        r.thread_sharing.for_runs = vec!["other".into()];
        assert!(use_lines(&r).contains("Gave back 4 threads for other"));
        let why = why_runs(&r);
        assert!(why.ends_with("for 4.2s; held back by memory\n"), "{why}");
        r.claim = true;
        assert_eq!(use_lines(&r), "", "the run that it is part of says it");
    }

    /// A run with a test that hangs names it on its own line, however many targets it has.
    #[test]
    fn a_running_run_names_the_test_far_over_its_usual_time() {
        let mut r = running(4_200);
        let mut target = target("web", None);
        let hangs = |test: &str, ago| Late {
            test: Some(test.into()),
            started_ms: now_ms() - ago,
            usual_ms: Some(400),
            cap_ms: Some(900_000),
            not_back: None,
        };
        target.late = vec![hangs("a::hangs", 123_000), hangs("b", 60_000)];
        r.targets = Some(vec![target]);
        let line = running_line(&r);
        let said = "started by you, web: a::hangs has run 2m03s, usually within 400ms; \
                    1 more far over their usual time\n";
        assert!(line.ends_with(said), "{line}");
        // A unit of a gate may have the name of a target.
        r.targets.as_mut().expect("its target")[0].rung = Some("lint".into());
        let line = running_line(&r);
        assert!(line.contains(", lint web: a::hangs has run"), "{line}");
    }

    fn target(name: &str, waits: Option<&str>) -> fastgate_base::progress::Target {
        fastgate_base::progress::Target {
            name: name.into(),
            state: fastgate_base::progress::State::Building,
            started_ms: Some(1),
            ended_ms: None,
            filter: None,
            usual_ms: None,
            tests: None,
            waits: waits.map(str::to_owned),
            needs: Vec::new(),
            rung: None,
            late: Vec::new(),
        }
    }

    /// A run that waits for room to start a command says so on its own line and in `queue why`.
    #[test]
    fn a_running_run_tells_the_target_that_waits_for_room() {
        let mut r = running(4_200);
        r.targets = Some(vec![target("a", None), target("b", Some("memory is low"))]);
        let said = "b waits for room to start a command: memory is low";
        let line = running_line(&r);
        assert!(
            line.ends_with(&format!("started by you, {said}\n")),
            "{line}"
        );
        let run = r.run.clone();
        let why = Why {
            run: &run,
            state: "running",
            ahead: Vec::new(),
            waiting: None,
            running: Some(&r),
            memory_start_block: None,
        };
        let text = why_text(&why);
        assert!(text.ends_with(&format!("for 4.2s; {said}\n")), "{text}");
    }

    /// A disk below its floor holds back a run that did not start yet, and no other.
    #[test]
    fn a_low_disk_holds_back_only_a_run_that_did_not_start() {
        let mut r = running(4_200);
        r.disk_start_block = Some("/ is low".into());
        let text = |r: &Running| {
            why_text(&Why {
                run: &r.run,
                state: "running",
                ahead: Vec::new(),
                waiting: None,
                running: Some(r),
                memory_start_block: Some("memory is low".into()),
            })
        };
        let memory = "; new work must wait: memory is low\n";
        let goes_on = format!("for 4.2s; it goes on, and no new run starts: / is low{memory}");
        assert!(text(&r).ends_with(&goes_on), "{}", text(&r));
        r.waiting_to_start = true;
        let waits = format!("for 4.2s; new work must wait: / is low{memory}");
        assert!(text(&r).ends_with(&waits), "{}", text(&r));
    }

    #[test]
    fn queue_lines_write_durations_in_the_one_shape_every_view_uses() {
        assert_eq!(
            running_line(&running(4_200)),
            "  run-a  p  slot-1  api (suite)  for 4.2s, started by you\n"
        );
        assert_eq!(
            running_line(&running(62_000)),
            "  run-a  p  slot-1  api (suite)  for 1m02s, started by you\n"
        );
        assert_eq!(
            waiting_line(&waiting(850, Some(3_000))),
            "  1. run-b  p  slot-2  web (edit)  waited 850ms (about 3.0s more), started by you: it needs 2 threads\n"
        );
        let w = waiting(0, Some(400));
        let why = Why {
            run: &w.run,
            state: "waiting",
            ahead: Vec::new(),
            waiting: Some(&w),
            running: None,
            memory_start_block: None,
        };
        assert_eq!(
            why_text(&why),
            "run run-b waits at place 1: it needs 2 threads; about 400ms more\n"
        );
    }

    /// A reason with numbers of its own stands behind the word that every view has for it.
    #[test]
    fn a_wait_has_the_word_that_every_view_has_for_it() {
        use fastgate_schedule::schedule::Reason;
        let mut w = waiting(48_000, None);
        w.reason = Some(Reason::ShareMemory {
            need: 2,
            free: 1,
            checkout: false,
        });
        let line = waiting_line(&w);
        assert!(
            line.contains("  waited 48s for memory, started by"),
            "{line}"
        );
        let why = Why {
            run: &w.run,
            state: "waiting",
            ahead: Vec::new(),
            waiting: Some(&w),
            running: None,
            memory_start_block: None,
        };
        let said = "run run-b waits at place 1 for memory: it needs 2 threads\n";
        assert_eq!(why_text(&why), said);
        let mut service = waiting(48_000, None);
        service.memory = 13 << 30;
        service.service_bytes = 9 << 30;
        let why = Why {
            waiting: Some(&service),
            ..why
        };
        let split = "4.0 GiB for the run and 9.0 GiB for its services";
        assert!(waiting_line(&service).contains(split));
        assert!(why_text(&why).contains(split));
    }
}
