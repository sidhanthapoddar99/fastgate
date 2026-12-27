//! The times of targets and tests, the build folders, and what the projects' own analysis
//! suggests.

use super::{AGENT_KS, CSWAP, DOCS, FASTGATE, GB, HARBOR, MINUTE, NOW, tree};
use fastgate_status::{
    Analytics, Builds, CaseLists, CaseTimes, Insight, InsightProject, Part, ProjectInsights,
    Shared, StatusSet, Timings, Tracked, UnitKind, WorktreeBuild,
};
use std::collections::BTreeMap;

const READ: u64 = NOW as u64 - 800;

pub(super) fn read() -> (Analytics, Timings) {
    let folder = |project: &str, slot: &str, gb: u64| WorktreeBuild {
        project: Some(project.into()),
        worktree: tree(project, slot).into(),
        bytes: Some(gb * GB),
    };
    let worktrees = vec![
        folder(HARBOR, "slot-2", 44),
        folder(HARBOR, "slot-3", 42),
        folder(HARBOR, "slot-1", 31),
        folder(HARBOR, "slot-4", 31),
        folder(FASTGATE, "slot-4", 30),
        folder(FASTGATE, "slot-1", 21),
        folder(AGENT_KS, "main", 9),
        folder(CSWAP, "main", 4),
        folder(DOCS, "main", 1),
    ];
    let analytics = Analytics {
        projects: Some(Vec::new()),
        builds: Part::Read(Shared::from(Builds {
            storage: Some(Part::Read(storage())),
            bytes: worktrees.iter().filter_map(|w| w.bytes).sum(),
            worktrees,
            unknown: Vec::new(),
            measured_at_ms: NOW as u64 - 3 * MINUTE,
        })),
        read_at_ms: READ,
    };
    let timings = Timings {
        targets: Some(Vec::new()),
        cases: Part::Read(cases().into()),
        read_at_ms: READ,
    };
    (analytics, timings)
}

/// The twenty-five slowest tests of the machine: target, test and usual time in tenths of a
/// second.
const SLOWEST: [(&str, &str, u64); 25] = [
    ("fastgate", "queue::admission::a_full_machine_waits", 142),
    ("fastgate", "gate::ladder::the_whole_ladder_is_green", 118),
    ("fastgate", "store::concurrent::sixteen_writers", 99),
    ("vector", "index::build::a_million_rows", 88),
    ("api", "search::reindex_while_reading", 81),
    ("fastgate", "run::reuse::a_changed_input_runs_fresh", 74),
    ("fastgate", "exec::launch::a_cancel_ends_the_tree", 66),
    ("vector", "index::build::resumes_after_a_stop", 63),
    ("api", "projects::import_ten_thousand", 58),
    ("web", "editor: opens a large board", 54),
    ("fastgate", "store::migrates_from_every_version", 51),
    ("fastgate", "queue::lease::a_dead_holder_is_retired", 48),
    ("api", "billing::closes_a_month", 44),
    ("vector", "search::recall_holds_at_ten_million", 42),
    ("web", "sidebar: keeps its width", 39),
    ("rust", "graph::walks_the_whole_tree", 36),
    ("api", "projects::archive_hides_it", 33),
    ("fastgate", "cache::sampling::finds_a_wrong_pass", 31),
    ("db-migrations", "from_empty_to_newest", 29),
    ("api", "search::filters_by_label", 27),
    ("web", "canvas: undo after a paste", 26),
    ("rust", "render::every_page_once", 24),
    ("vector", "quantize::keeps_the_order", 22),
    ("unit", "accounts::switches_while_running", 21),
    ("fastgate", "lint::changed_files_only", 19),
];

fn cases() -> CaseLists {
    let all = SLOWEST.map(|(target, case, usual)| CaseTimes {
        project: match target {
            "fastgate" => FASTGATE,
            "rust" => AGENT_KS,
            "unit" => CSWAP,
            _ => HARBOR,
        }
        .into(),
        target: target.into(),
        case_id: case.into(),
        runs: 50,
        last_ms: usual * 100,
        previous_ms: None,
        p50_ms: usual * 100,
        p95_ms: usual * 130,
        last_status: "passed".into(),
    });
    CaseLists {
        slowing: Vec::new(),
        slowest: all.into(),
        read_at_ms: READ,
    }
}

/// What the projects' own analysis found when their last runs ended.
pub(crate) fn insights() -> ProjectInsights {
    let slower = |target: &str, before: u64, now: u64| Insight {
        code: "FG6914".into(),
        target: target.into(),
        kind: UnitKind::Test,
        subject: None,
        // As the analysis gives them: the medians of the last three runs and the three before.
        evidence: BTreeMap::from([
            ("recent_median_ms".into(), now * 1_000),
            ("older_median_ms".into(), before * 1_000),
            ("growth_bp".into(), (now - before) * 10_000 / before),
            ("runs_per_window".into(), 3),
        ]),
        message: format!(
            "Investigate the slowdown in {target}. The recent median rose from {before}.0s to \
             {now}.0s."
        ),
        next: times(target),
        strength: (now - before) * 10_000 / before,
    };
    let split = Insight {
        code: "FG6910".into(),
        target: "fastgate".into(),
        kind: UnitKind::Test,
        subject: Some("queue admission::a_full_machine_waits".into()),
        evidence: BTreeMap::from([
            ("alone_ms".into(), 14_200),
            ("last_runs".into(), 9),
            ("runs".into(), 12),
            ("target_median_wall_ms".into(), 183_000),
        ]),
        message: "Split queue admission::a_full_machine_waits, or shorten what it waits for. It \
                  ended last in 9 of 12 full runs over 4 days, and ran on for 14s after every \
                  other test had ended."
            .into(),
        next: times("fastgate"),
        strength: 14_200,
    };
    let slowest = Insight {
        code: "FG6911".into(),
        target: "fastgate".into(),
        kind: UnitKind::Test,
        subject: None,
        evidence: BTreeMap::from([("share_bp".into(), 6_100)]),
        message: "Review the 20 slowest cases in fastgate. They account for 61% of measured case \
                  time. Split the slow tests or move them to a separate target."
            .into(),
        next: times("fastgate"),
        strength: 6_100,
    };
    let setup = Insight {
        code: "FG6920".into(),
        target: "api".into(),
        kind: UnitKind::Test,
        subject: None,
        evidence: BTreeMap::from([
            ("most_saved_ms".into(), 98_800),
            ("setup_ms".into(), 988_000),
            ("tests_ms".into(), 532_000),
            ("runs".into(), 12),
            ("most_ms".into(), 610_000),
            ("most_times".into(), 412),
        ]),
        message: "Cut the setup of api, most of all the fixture `database`. In 12 full runs over \
                  4 days its tests took 8m52s and their setup 16m28s, added up over all tests. \
                  Of the newest run's setup, the fixture `database` took 10m10s and happened 412 times."
            .into(),
        next: times("api"),
        strength: 98_800,
    };
    let limit = Insight {
        code: "FG6921".into(),
        target: "api".into(),
        kind: UnitKind::Test,
        subject: Some("timeout".into()),
        evidence: BTreeMap::from([
            ("limit_ms".into(), 7_200_000),
            ("proposed_ms".into(), 900_000),
            ("longest_ms".into(), 152_000),
            ("runs".into(), 12),
        ]),
        message:
            "Set `limit: 15m` for api. It is 2h now, in `.fastgate/boundaries/api.yaml` line 6, \
                  and the longest of 12 full runs over 4 days took 2m32s. So a target that hangs \
                  holds a run up for 2h00m."
                .into(),
        next: ["fastgate", "config", "explain", "--", "api", "limit"]
            .map(str::to_owned)
            .into(),
        strength: 7_200_000,
    };
    let never_red = Insight {
        code: "FG6922".into(),
        target: "rust".into(),
        kind: UnitKind::Test,
        subject: None,
        evidence: BTreeMap::from([
            ("runs".into(), 124),
            ("days".into(), 28),
            ("week_ms".into(), 1_023_000),
        ]),
        message: "Look at what rust guards, and run it less often if that seldom changes. It was \
                  never red in 124 full runs over 28 days, and costs 17m03s a week. That does not \
                  show that it guards nothing. `selection = \"opt-in\"` leaves it out of a plain \
                  `fastgate run` and of the gate, and `fastgate run rust` still runs it."
            .into(),
        next: ["fastgate", "analyze", "--since", "30d", "--target", "rust"]
            .map(str::to_owned)
            .into(),
        strength: 1_023_000,
    };
    // Each with a history: one in progress, two never looked at, one called fixed that came back.
    let followed = |s: &Insight, id: &str, status: &str, (seen, days): (u64, u64)| Tracked {
        key: s.key(),
        id: id.into(),
        status: status.into(),
        seen,
        missing: 0,
        first_ms: READ - days * 86_400_000,
        first: Some(super::runs::shown_by(&format!("first of {id}"))),
        last_seen_ms: Some(READ),
        last: Some(super::runs::shown_by(id)),
        set: (status != "not-started").then(|| StatusSet {
            by: "person".into(),
            at_ms: READ - 86_400_000,
            fastgate: Some("0.1.230".into()),
        }),
    };
    let tracked = [
        followed(&split, "5a1c09e2", "in-progress", (6, 4)),
        followed(&slowest, "7e20b6a4", "not-started", (5, 4)),
        followed(
            &slower("fastgate", 152, 192),
            "0b7d4f13",
            "not-started",
            (3, 2),
        ),
        followed(
            &slower("api", 116, 152),
            "c3e8a2d0",
            "not-addressed",
            (9, 6),
        ),
        followed(&setup, "91f4b7c6", "not-started", (4, 3)),
        followed(&limit, "2d6e80a5", "not-started", (4, 3)),
        followed(&never_red, "e07c35d1", "not-started", (2, 1)),
    ];
    let of = |project: &str, suggestions: Vec<Insight>| InsightProject {
        project: project.into(),
        read_at_ms: READ,
        tracked: tracked
            .iter()
            .filter(|t| suggestions.iter().any(|s| s.key() == t.key))
            .cloned()
            .collect(),
        suggestions,
    };
    ProjectInsights {
        projects: vec![
            of(FASTGATE, vec![split, slowest, slower("fastgate", 152, 192)]),
            of(HARBOR, vec![slower("api", 116, 152), setup, limit]),
            of(AGENT_KS, vec![never_red]),
        ],
        read_at_ms: READ,
    }
}

fn times(target: &str) -> Vec<String> {
    ["fastgate", "times", "--slowest", "20", "--", target]
        .map(str::to_owned)
        .into()
}

fn storage() -> fastgate_status::Storage {
    use fastgate_status::{Retention, Storage, StoredProject};
    let project = |id: &str, gb: u64| StoredProject {
        project: id.into(),
        bytes: Some(gb * GB),
        builds: Some((gb - 1) * GB),
        passes: Some(GB / 2),
        logs: Some(GB / 4),
        graph: Some(GB / 4),
        removed: Some(0),
        runs: 47,
        next_bytes: Some(GB / 8),
        command: None,
    };
    Storage {
        level: Some(fastgate_status::SpaceLevel::Fine),
        total_bytes: Some(25 * GB),
        projects: vec![project(HARBOR, 18), project(FASTGATE, 7)],
        last_cleanup_ms: Some(NOW as u64 - 70 * MINUTE),
        retention: Some(Retention {
            history_days: 90,
            cache_days: 7,
            old_builds_after_days: 3,
            old_builds_keep: 2,
        }),
    }
}
