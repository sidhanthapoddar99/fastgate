//! `fastgate queue` and `fastgate queue why`: the queue as it stands, and why a run waits.

use super::observe;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_base::format::{bytes, duration};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::view::{Containment, Running, Snapshot, Waiting};
use fastgate_schedule::Class;
use serde::Serialize;
use std::fmt::Write;

/// The queue as it stands; the machine alone when there is no queue yet.
fn snapshot() -> Result<(Snapshot, Vec<Diagnostic>), Failure> {
    let (queue, limits, warnings) = observe()?;
    let snap = match queue {
        Some(q) => q.snapshot()?,
        None => Snapshot::idle(&limits)?,
    };
    Ok((snap, warnings))
}

pub(crate) fn list() -> Result<Outcome, Failure> {
    let (snap, mut diagnostics) = snapshot()?;
    diagnostics.extend(snap.damaged.iter().map(|x| damaged(&x.run, &x.why)));
    let mut out = Outcome::new().text(text(&snap)).diagnostics(diagnostics);
    if !snap.waiting.is_empty() {
        out = out.next("fastgate queue why");
    }
    Ok(out.field("queue", &snap))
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
        "machine: {} threads, {:.1} busy; {} ({} available)\n\
         budget: {} threads and {}; the reserve keeps {} threads and {} free; floor {}\n",
        m.threads,
        m.busy_threads,
        bytes(m.memory_total),
        bytes(m.memory_available),
        b.threads,
        bytes(b.memory),
        b.reserve_threads,
        bytes(b.reserve_memory),
        bytes(b.floor),
    );
    let _ = writeln!(out, "process containment: {}", containment(s.containment));
    if s.running.is_empty() && s.waiting.is_empty() && s.damaged.is_empty() {
        out.push_str("\nnothing runs or waits\n");
    }
    if !s.running.is_empty() {
        let _ = writeln!(out, "\nrunning ({}):", s.running.len());
        for r in &s.running {
            out.push_str(&running_line(r));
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

fn running_line(r: &Running) -> String {
    let used = r
        .memory_now
        .map(|n| format!(", using {}", bytes(n)))
        .unwrap_or_default();
    let orphan = if r.holder_alive {
        ""
    } else {
        ", its starter gone"
    };
    let uncertainty = r
        .group_uncertainty
        .as_ref()
        .map_or(String::new(), |why| format!(", {why}"));
    format!(
        "  {}  {}  {}  {} ({})  {} threads, {}{used}  for {}{orphan}{uncertainty}\n",
        r.run,
        r.project,
        folder(&r.worktree),
        r.target,
        class(r.class),
        r.threads,
        bytes(r.memory),
        duration(r.running_ms)
    )
}

fn waiting_line(w: &Waiting) -> String {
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
        "  {place} {}  {}  {}  {} ({})  waited {}{eta}: {}\n",
        w.run,
        w.project,
        folder(&w.worktree),
        w.target,
        class(w.class),
        duration(w.waited_ms),
        w.why
    )
}

/// A worktree by its folder's name, which tells a project's worktrees apart; the JSON has the
/// whole path.
fn folder(worktree: &std::path::Path) -> std::borrow::Cow<'_, str> {
    worktree
        .file_name()
        .map_or_else(|| worktree.to_string_lossy(), |n| n.to_string_lossy())
}

/// A class as the JSON spells it.
fn class(c: Class) -> &'static str {
    match c {
        Class::Edit => "edit",
        Class::Suite => "suite",
    }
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
    let (snap, mut warnings) = snapshot()?;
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
            .map(|w| one(&snap, &w.run))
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
        .next("fastgate queue"))
}

fn one<'a>(snap: &'a Snapshot, run: &'a RunId) -> Result<Why<'a>, Failure> {
    if let Some(fault) = snap.damaged.iter().find(|d| d.run == run.as_str()) {
        return Err(damaged(&fault.run, &fault.why).into());
    }
    if let Some(r) = snap.running.iter().find(|r| &r.run == run) {
        return Ok(Why {
            run,
            state: "running",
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

fn why_text(w: &Why) -> String {
    if let Some(r) = w.running {
        let mut text = format!(
            "run {} runs: {} threads and {}, for {}",
            w.run,
            r.threads,
            bytes(r.memory),
            duration(r.running_ms)
        );
        for why in [&r.disk_start_block, &w.memory_start_block]
            .into_iter()
            .flatten()
        {
            let _ = write!(text, "; new work must wait: {why}");
        }
        text.push('\n');
        return text;
    }
    let Some(wait) = w.waiting else {
        return String::new();
    };
    let mut out = format!("run {} waits", w.run);
    if wait.place > 0 {
        let _ = write!(out, " at place {}", wait.place);
    }
    let _ = write!(out, ": {}", wait.why);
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::Priority;

    fn running(running_ms: u64) -> Running {
        Running {
            run: RunId::new("run-a").expect("id"),
            project: "p".into(),
            worktree: "/w/slot-1".into(),
            target: "api".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            threads: 4,
            memory: 3 << 29,
            memory_now: None,
            cpu_threads: None,
            running_ms,
            pid: 1,
            holder_alive: true,
            machine_charge: true,
            parent_project: None,
            claim: false,
            group_uncertainty: None,
            disk_start_block: None,
        }
    }

    fn waiting(waited_ms: u64, estimate_ms: Option<u64>) -> Waiting {
        Waiting {
            run: RunId::new("run-b").expect("id"),
            project: "p".into(),
            worktree: "/w/slot-2".into(),
            target: "web".into(),
            class: Class::Edit,
            priority: Priority::Normal,
            threads_min: 1,
            threads_max: 2,
            memory: 1 << 30,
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

    #[test]
    fn queue_lines_write_durations_in_the_one_shape_every_view_uses() {
        assert_eq!(
            running_line(&running(4_200)),
            "  run-a  p  slot-1  api (suite)  4 threads, 1.5 GiB  for 4.2s\n"
        );
        assert_eq!(
            running_line(&running(62_000)),
            "  run-a  p  slot-1  api (suite)  4 threads, 1.5 GiB  for 1m02s\n"
        );
        assert_eq!(
            waiting_line(&waiting(850, Some(3_000))),
            "  1. run-b  p  slot-2  web (edit)  waited 850ms (about 3.0s more): it needs 2 threads\n"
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

    /// Every backend's line and JSON name: the Linux ones as they always read, and the Windows
    /// and macOS ones kept in the second golden set. A macOS queue never says its memory is
    /// capped.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_profile_names_its_containment_in_text_and_json() {
        use crate::runview::limits::tests as limits;
        use fastgate_exec::isolation::fake::Profile;
        let schema = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../schemas/commands/queue.json"),
        )
        .expect("the queue schema");
        for profile in Profile::ALL {
            let named = Containment::of(profile.declared().backend);
            let json = serde_json::to_value(named).expect("json");
            assert!(schema.contains(&json.to_string()), "{json}");
            let line = format!("process containment: {}\n", containment(named));
            match profile {
                Profile::LinuxSystemd => {
                    assert_eq!(line, "process containment: systemd user scopes\n")
                }
                Profile::LinuxGroup => assert_eq!(
                    line,
                    "process containment: process groups (no systemd user scope)\n"
                ),
                Profile::Macos => assert!(!line.contains("capped"), "{line}"),
                Profile::Windows => {}
            }
            if matches!(profile, Profile::Windows | Profile::Macos) {
                let now = format!("--- text ---\n{line}--- json ---\n{{\"containment\":{json}}}\n");
                limits::golden(profile, "queue.txt", &now);
            }
        }
    }
}
