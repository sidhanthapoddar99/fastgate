//! The documents that every page is drawn with: a full one, the sample, one where nothing could
//! be read, one of a new machine, and a very large one.

use super::story::{self as made, HARBOR};
use crate::app::opened::{Opened, What};
use fastgate_status::{
    Analytics, Builds, CaseLists, Commands, Part, ProjectInsights, Shared, Status, Switch, Timings,
};

/// Saturday 12 December 2026, 14:32:07, at UTC+5:30: five projects, three runs, two that wait.
pub(crate) fn story() -> Status {
    made::status()
}

/// The story with this run as its newest one.
pub(crate) fn with_run(run: fastgate_status::CommandRun) -> Status {
    let mut doc = story();
    if let Part::Read(commands) = &mut doc.commands {
        commands.runs.insert(0, run);
    }
    doc
}

/// `doc` with nothing that runs or waits, so a list of runs starts with the one that ended last.
pub(crate) fn quiet(mut doc: Status) -> Status {
    if let Part::Read(queue) = &mut doc.queue {
        queue.running.clear();
        queue.waiting.clear();
    }
    doc
}

/// The story with this run as the only one that goes on, and none that waits.
pub(crate) fn with_running(run: fastgate_status::Running) -> Status {
    let mut doc = quiet(story());
    if let Part::Read(queue) = &mut doc.queue {
        queue.running = vec![run];
    }
    doc
}

/// The sample document of the status crate.
pub(crate) fn sample() -> Status {
    let text = include_str!("../../../../data/status/tests/fixtures/status.json");
    serde_json::from_str(text).expect("the sample is a status document")
}

const LOCKED: &str = "the store is locked";

fn locked<T>() -> Part<T> {
    Part::Unknown { why: LOCKED.into() }
}

/// The story with every part unknown, for the reason "the store is locked".
pub(crate) fn blank() -> Status {
    let mut doc = story();
    doc.host = None;
    doc.local = locked();
    doc.machine = locked();
    doc.queue = locked();
    doc.share = locked();
    doc.history = locked();
    doc.timings = locked();
    doc.analytics = locked();
    doc.insights = locked();
    doc.vulnerabilities = locked();
    doc.commands = locked();
    doc.disks = locked();
    doc.config = locked();
    doc.activity = locked();
    doc.recent.clear();
    for ability in &mut doc.capabilities {
        ability.state = Switch::Unknown;
        ability.detail = LOCKED.into();
        ability.enable = None;
    }
    doc
}

/// The story with nothing running, no run, no cause and no day.
pub(crate) fn fresh() -> Status {
    let mut doc = quiet(story());
    let read_at_ms = doc.at_ms;
    if let Part::Read(share) = &mut doc.share {
        share.projects.clear();
        (share.runs, share.threads_granted, share.memory_granted) = (0, 0, 0);
        (share.cpu_threads, share.cpu_threads_measured) = (Some(0.0), 0.0);
        (share.memory, share.memory_measured) = (Some(0), 0);
    }
    doc.commands = Part::Read(Shared::from(Commands {
        runs: Vec::new(),
        listed: fastgate_status::Listed {
            project: None,
            without: Vec::new(),
            limit: 1_000,
        },
        ahead: 0,
        kept: 0,
        oldest_ms: None,
        keep_days: 90,
        causes: Vec::new(),
        days: Vec::new(),
        targets: Vec::new(),
        written: Vec::new(),
        recipe_cache: Vec::new(),
        builds: Vec::new(),
        read_at_ms,
    }));
    doc.activity = Part::Read(Shared::from(fastgate_status::Activity {
        read_at_ms,
        keep_days: 90,
        ..fastgate_status::Activity::default()
    }));
    doc.timings = Part::Read(Timings {
        targets: Some(Vec::new()),
        cases: Part::Read(Shared::from(CaseLists {
            slowest: Vec::new(),
            slowing: Vec::new(),
            read_at_ms,
        })),
        read_at_ms,
    });
    doc.analytics = Part::Read(Analytics {
        projects: Some(Vec::new()),
        builds: Part::Read(Shared::from(Builds {
            storage: None,
            worktrees: Vec::new(),
            bytes: 0,
            unknown: Vec::new(),
            measured_at_ms: read_at_ms,
        })),
        read_at_ms,
    });
    doc.insights = Part::Read(Shared::from(ProjectInsights {
        projects: Vec::new(),
        read_at_ms,
    }));
    doc.vulnerabilities = Part::None {
        why: "no project's packages were checked yet: `fastgate run` and `fastgate \
              vulnerabilities` check them"
            .into(),
    };
    if let Part::Read(disks) = &mut doc.disks {
        for disk in &mut disks.disks {
            disk.days.clear();
        }
    }
    doc
}

/// [`busy`] with every run in harbor, so the list of one project is a long one.
pub(crate) fn long() -> Status {
    let mut doc = busy();
    if let Part::Read(c) = &mut doc.commands {
        c.runs
            .iter_mut()
            .for_each(|run| run.project = HARBOR.into());
    }
    doc
}

/// 4,000 target days, 100 runs, 100 causes, 14 projects.
pub(crate) fn busy() -> Status {
    let mut doc = story();
    let Part::Read(c) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    // These runs replace the story's projects, so the story's storage is no longer theirs.
    if let Some(builds) = doc.analytics.read_mut().and_then(|a| a.builds.read_mut()) {
        builds.storage = None;
    }
    let project = |n: usize| format!("project-{:02}-{:012x}", n % 14, n % 14);
    let days: Vec<_> = c.days.clone();
    c.days = (0..14 * 30)
        .map(|n| {
            let mut day = days[n % days.len()].clone();
            day.project = project(n);
            day.age = (n / 14) as u32;
            day
        })
        .collect();
    let targets: Vec<_> = c.targets.clone();
    c.targets = (0..4_000)
        .map(|n| {
            let mut day = targets[n % targets.len()].clone();
            day.project = project(n);
            day.age = (n / 14 % 30) as u32;
            day.target = format!("{}-{}", day.target, n / 420);
            day
        })
        .collect();
    let runs: Vec<_> = c.runs.clone();
    c.runs = (0..100)
        .map(|n| {
            let mut run = runs[n % runs.len()].clone();
            run.id = format!("busy-{n}");
            run.project = project(n);
            run.started_ms = made::NOW - n as i64 * 240_000;
            run
        })
        .collect();
    let causes: Vec<_> = c.causes.clone();
    c.causes = (0..100)
        .map(|n| {
            let mut cause = causes[n % causes.len()].clone();
            cause.project = project(n);
            cause.key = format!("{n:032x}");
            cause.last_ms -= n as i64 * 1_000;
            cause
        })
        .collect();
    doc
}

/// The story's failed run of Friday, opened.
pub(crate) fn opened_run() -> Opened {
    let doc = story();
    let runs = doc.commands.read();
    let runs = runs.expect("the story has its commands").runs.iter();
    let mut failed = runs.filter(|r| r.command == "gate" && r.result == "failed");
    let run = failed.next().expect("a failed gate").clone();
    Opened::new(What::Run(Box::new(run)), None)
}
