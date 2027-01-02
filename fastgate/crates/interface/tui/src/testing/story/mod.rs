//! One made-up machine on a Saturday afternoon: five projects, three runs, two that wait, and
//! two weeks of history. Every number agrees with the others, so a page can be checked by hand:
//! the projects add up to the totals, and the parts of a run to its whole time.

mod activity;
mod causes;
mod days;
mod live;
mod packages;
mod runs;
mod settings;
mod speed;
#[cfg(test)]
mod tests;

use fastgate_base::starter::Starter;
use fastgate_status::{Commands, LocalTime, Part, Status, UtcOffset};

/// Saturday 12 December 2026, 14:32:07, at UTC+5:30.
pub(crate) const NOW: i64 = 1_797_066_127_000;
const OFFSET: i32 = 330;
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const GIB: u64 = 1 << 30;
const GB: u64 = 1_000_000_000;

pub(crate) const HARBOR: &str = "harbor-3c1d2e4f5a6b";
pub(crate) const FASTGATE: &str = "fastgate-77ab01cd23ef";
pub(crate) const AGENT_KS: &str = "notebook-5e6f7a8b9c0d";
pub(crate) const CSWAP: &str = "lumen-1f2e3d4c5b6a";
pub(crate) const DOCS: &str = "docs-site-9a8b7c6d5e4f";

/// The home folder of the person in the story.
pub(crate) const HOME: &str = "/home/dev";

pub(crate) use speed::insights;

fn project(name: &str) -> &'static str {
    match name {
        "harbor" => HARBOR,
        "fastgate" => FASTGATE,
        "notebook" => AGENT_KS,
        "lumen" => CSWAP,
        "docs-site" => DOCS,
        _ => panic!("no project {name} in the story"),
    }
}

/// A checkout of a project: `main`, or a slot inside it.
/// Each worktree of the story has one that works in it.
fn starter(slot: &str) -> Starter {
    match slot {
        "main" => Starter::Person,
        "slot-5" => Starter::Ci,
        slot => Starter::Agent {
            name: match slot {
                "slot-1" => "Codex",
                "slot-3" => "Antigravity",
                _ => "Claude Code",
            }
            .into(),
            session: None,
        },
    }
}

fn tree(project: &str, slot: &str) -> String {
    let name = [HARBOR, FASTGATE, AGENT_KS, CSWAP, DOCS]
        .into_iter()
        .find(|id| *id == project)
        .and_then(|id| id.rsplit_once('-'))
        .map_or(project, |(name, _)| name);
    let main = format!("{HOME}/projects/{name}");
    if slot == "main" {
        main
    } else {
        format!("{main}/.worktrees/{slot}")
    }
}

/// A clock time such as `14:27`, this many days ago.
fn at(days: i64, clock: &str) -> i64 {
    let (h, m) = clock.split_once(':').expect("a clock time");
    let minutes = h.parse::<i64>().expect("hours") * 60 + m.parse::<i64>().expect("minutes");
    let midnight = NOW - (14 * 3600 + 32 * 60 + 7) * 1000;
    midnight - days * 86_400_000 + minutes * 60_000
}

pub(super) fn status() -> Status {
    let (analytics, timings) = speed::read();
    Status {
        format: fastgate_status::FORMAT,
        at_ms: NOW as u64,
        fastgate: "0.1.230".into(),
        host: Some("dev-desktop".into()),
        system: Some("Ubuntu 24.04.1 LTS · x86_64".into()),
        local: Part::Read(LocalTime {
            offsets: vec![UtcOffset {
                from_ms: at(92, "00:00"),
                minutes: OFFSET,
            }],
        }),
        folder: tree(FASTGATE, "slot-3").into(),
        machine: Part::Read(live::machine()),
        queue: Part::Read(live::queue()),
        share: Part::Read(live::share()),
        history: Part::Read(fastgate_status::History {
            runs: Vec::new(),
            read_at_ms: NOW as u64 - 400,
        }),
        timings: Part::Read(timings),
        analytics: Part::Read(analytics),
        insights: Part::Read(speed::insights().into()),
        commands: Part::Read(commands().into()),
        disks: Part::Read(live::disks()),
        vulnerabilities: Part::Read(packages::vulnerabilities().into()),
        secrets: Some(Part::Read(packages::secrets().into())),
        config: Part::Read(settings::config()),
        capabilities: settings::abilities(),
        remote: fastgate_status::Remote::none_configured(),
        recent: live::recent(),
        activity: Part::Read(activity::activity().into()),
        runs_window: None,
        project_runs: None,
        checkout_runs: None,
        temporary: Part::Read(fastgate_status::TemporaryProjects {
            projects: Vec::new(),
            read_at_ms: NOW as u64 - 900,
        }),
    }
}

fn commands() -> Commands {
    let days = days::commands();
    let count = |d: &fastgate_status::CommandDay| {
        u64::from(d.passed + d.failed + d.not_run + d.interrupted)
    };
    Commands {
        runs: runs::listed(),
        listed: fastgate_status::Listed {
            project: None,
            without: Vec::new(),
            limit: 1_000,
        },
        ahead: 0,
        kept: days.iter().map(count).sum(),
        oldest_ms: Some(at(13, "09:12")),
        keep_days: 90,
        causes: causes::all(),
        days,
        targets: days::targets(),
        // The view adds up the days itself.
        written: Vec::new(),
        recipe_cache: Vec::new(),
        builds: days::builds(),
        read_at_ms: NOW as u64 - 400,
    }
}

pub(super) use live::{allowed, looked};
pub(crate) use runs::graphs;
pub(super) use runs::logs;

/// The zip an export of the story writes.
pub(crate) fn exported() -> crate::export::Written {
    crate::export::Written {
        path: format!("{HOME}/Downloads/fastgate-export-20261212-143207.zip"),
        bytes: 31_457_280,
        files: 1_204,
        taken_out: 5_812,
        left_out: 1,
        note: None,
    }
}

/// What the program answers an export of the story with: a step, then the zip.
pub(crate) fn export_answers() -> Vec<crate::export::ExportMove> {
    let step = crate::export::Progress {
        part: "run-logs".into(),
        done: 602,
        of: 1_204,
    };
    vec![
        crate::export::ExportMove::Step(step),
        crate::export::ExportMove::Done(Ok(exported())),
    ]
}
