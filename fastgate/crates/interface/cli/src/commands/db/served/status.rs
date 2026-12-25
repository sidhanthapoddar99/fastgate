//! `fastgate db status` and `fastgate db gc`.

use crate::frame::spec::{Failure, Outcome};
use fastgate_db::gc::{self, Stop};
use fastgate_db::status::{Report, ServerReport};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::Store;
use fastgate_store::{Area, Home};
use fastgate_workspace::config::database::DbSection;
use std::fmt::Write;
use std::time::Duration;

pub(super) fn status() -> Result<Outcome, Failure> {
    let home = Home::open(&fastgate_store::locate()?)?;
    let queue = Store::existing(&home.path(Area::Queue))?;
    let report = fastgate_db::status::report(&home.path(Area::Db), queue.as_ref())?;
    let mut out = Outcome::new().text(text(&report)).field("db", &report);
    if !report.docker {
        out = out.diagnostic(Diagnostic::warning(
            &code::NO_DOCKER,
            "Docker did not answer, so only the records are shown",
        ));
    }
    Ok(out.next("fastgate db gc"))
}

pub(super) fn gc(stop_all: bool) -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    let home = Home::open(&located)?;
    let queue = Store::existing(&home.path(Area::Queue))?;
    let (stop, mut faults) = if stop_all {
        (Stop::Unheld, Vec::new())
    } else {
        let loaded = fastgate_workspace::config::load_global(&located.path).map_err(Failure)?;
        let minutes = u64::from(DbSection::default().idle_stop_minutes);
        let stop = Stop::IdleFor(Duration::from_secs(minutes * 60));
        (stop, loaded.warnings)
    };
    let borrowers = queue
        .as_ref()
        .map(|store| fastgate_db::Borrowers::new(store, super::maintain_borrower));
    let mut r = match gc::collect(&home.path(Area::Db), borrowers, stop) {
        Ok(report) => report,
        Err(fault) => {
            faults.insert(0, *fault);
            return Err(Failure(faults));
        }
    };
    let text = format!(
        "dropped {} copies of {} ended runs; stopped {} servers; removed {} containers, strays included; pruned the case records of {} old runs; dropped {} unused templates, {} dead builds and {} roles of gone copies{}",
        r.dropped_copies.len(),
        r.forgotten_runs.len(),
        r.stopped_servers.len(),
        r.removed_containers.len(),
        r.pruned_records.len(),
        r.dropped_templates.len(),
        r.dropped_builds.len(),
        r.dropped_roles.len(),
        r.kept.iter().fold(String::new(), |s, k| s + "\nkept: " + k),
    );
    // What could not be collected makes the run could-not-run, with the rest of the report kept.
    faults.append(&mut r.errors);
    Ok(Outcome::new()
        .text(text)
        .field("gc", &r)
        .diagnostics(faults)
        .next("fastgate db status"))
}

fn text(r: &Report) -> String {
    if r.servers.is_empty() {
        return "no test server has been started from this home\n".into();
    }
    let mut out = String::new();
    for s in &r.servers {
        server_text(&mut out, s);
    }
    for c in &r.stray_containers {
        let _ = writeln!(
            out,
            "stray container: {c} (`fastgate db gc` removes it or says how)"
        );
    }
    out
}

fn server_text(out: &mut String, s: &ServerReport) {
    let idle = s
        .idle_seconds
        .map_or("never used".into(), |i| format!("idle {i} s"));
    let held = if s.in_use {
        "held by a run"
    } else {
        "not held"
    };
    match &s.image {
        Some(image) => {
            let _ = writeln!(out, "server {} {image} ({held}, {idle})", s.identity);
        }
        None => {
            let _ = writeln!(
                out,
                "server {} stopped ({idle}); its next run starts it again",
                s.identity
            );
        }
    }
    for shard in &s.shards {
        let state = if shard.running {
            "running"
        } else {
            "not running"
        };
        let _ = writeln!(
            out,
            "  {} 127.0.0.1:{} {state}",
            shard.container, shard.port
        );
        if let Some(why) = &shard.unreachable {
            let _ = writeln!(out, "    unreachable: {why}");
        }
        for t in &shard.templates {
            let _ = writeln!(
                out,
                "    template {} {} MB{}",
                t.name,
                t.bytes / 1_000_000,
                age(t)
            );
        }
        for b in &shard.builds {
            let _ = writeln!(
                out,
                "    build, not usable yet {} {} MB{}",
                b.name,
                b.bytes / 1_000_000,
                age(b)
            );
        }
        for c in &shard.copies {
            let _ = writeln!(
                out,
                "    copy {} {} MB{}",
                c.name,
                c.bytes / 1_000_000,
                age(c)
            );
        }
        for run in &shard.runs {
            let _ = writeln!(
                out,
                "    run {} {} pid {} since {} ({})",
                run.run, run.database, run.pid, run.started_at, run.state
            );
        }
    }
}

/// `, made <n> s ago`, when the database's age is known.
fn age(d: &fastgate_db::status::DbReport) -> String {
    d.age_seconds
        .map(|a| format!(", made {a} s ago"))
        .unwrap_or_default()
}
