//! The sums behind Analytics in the story: two weeks of runs by three agents, a person and CI over
//! five projects, by hour for the last seven days. Before the oldest kept run there are none.

use super::at;
use fastgate_status::{Activity, Bucket, StarterSums};

const GIB: u64 = 1 << 30;
/// Who starts runs, and how many in a busy hour.
const STARTERS: [(&str, u64); 5] = [
    ("Claude Code", 5),
    ("Codex", 3),
    ("Antigravity", 1),
    ("person", 1),
    ("ci", 1),
];
/// The story's projects, by the IDs that the store keeps.
const PROJECTS: [&str; 5] = [
    super::HARBOR,
    super::FASTGATE,
    super::AGENT_KS,
    super::CSWAP,
    super::DOCS,
];
/// The oldest kept run, as in the commands part.
const OLDEST: u32 = 13;
/// The hour of the story's clock: 14:32.
const HOUR_NOW: u8 = 14;

pub(super) fn activity() -> Activity {
    let mut hours = Vec::new();
    let mut days = Vec::new();
    for age in 0..=OLDEST {
        let mut of_day: Vec<Bucket> = Vec::new();
        for hour in 0..24u8 {
            if age == 0 && hour > HOUR_NOW {
                break;
            }
            for b in hour_buckets(age, hour) {
                add(&mut of_day, &b);
                if age < 7 {
                    hours.push(b);
                }
            }
        }
        days.extend(of_day);
    }
    let starters = sums(&days);
    Activity {
        read_at_ms: super::NOW as u64 - 300,
        oldest_ms: Some(at(i64::from(OLDEST), "09:12")),
        keep_days: 92,
        hours,
        days,
        starters,
        left_out: 0,
    }
}

/// A number that looks random and is the same each time.
fn mix(values: &[u64]) -> u64 {
    values.iter().fold(2_166_136_261, |h, v| {
        (h ^ v).wrapping_mul(16_777_619) % 1_000_003
    })
}

fn hour_buckets(age: u32, hour: u8) -> Vec<Bucket> {
    // The story's today is a Saturday.
    let weekend = matches!(age % 7, 0 | 6);
    let mut all = Vec::new();
    for (s, (starter, busy)) in STARTERS.iter().enumerate() {
        let working = match *starter {
            "ci" => hour == 2 || (9..=18).contains(&hour) && hour.is_multiple_of(3),
            "person" => (10..=17).contains(&hour) && !weekend,
            _ => (8..=22).contains(&hour) && (!weekend || hour.is_multiple_of(2)),
        };
        if !working {
            continue;
        }
        for (p, project) in PROJECTS.iter().enumerate() {
            let roll = mix(&[u64::from(age), u64::from(hour), s as u64, p as u64]);
            let runs = (roll % (busy + 2)).saturating_sub(p as u64 / 2);
            if runs == 0 {
                continue;
            }
            all.push(bucket((age, hour), starter, project, runs, roll));
        }
    }
    all
}

fn bucket((age, hour): (u32, u8), starter: &str, project: &str, runs: u64, roll: u64) -> Bucket {
    let red = match starter {
        "Codex" => runs * 2 / 5,
        "Antigravity" => runs / 3,
        _ => u64::from(roll.is_multiple_of(6)).min(runs),
    };
    let whole_ms = runs * (60_000 + roll % 120_000);
    Bucket {
        age,
        day: format!("day-{age}"),
        hour: Some(hour),
        starter: starter.into(),
        project: project.into(),
        narrowed: false,
        runs,
        passed: runs - red,
        failed: red,
        whole_ms,
        waited_ms: whole_ms / 20,
        built_ms: whole_ms * 7 / 20,
        tested_ms: whole_ms * 12 / 20,
        tests: runs * (200 + roll % 900),
        // CI on a project with an old fastgate kept no counts.
        tests_unknown: u64::from(starter == "ci" && project == "lumen") * runs,
        reused: runs / 2,
        saved_ms: runs / 2 * 40_000,
        cpu_ms: whole_ms * (2 + roll % 5),
        reserved_most: Some((4 + roll % 13) * GIB),
        peak_most: Some((2 + roll % 6) * GIB),
        waited_memory: u64::from(roll.is_multiple_of(11)),
        ..Bucket::default()
    }
}

/// Adds a bucket of an hour to the day's bucket of its starter and project.
fn add(day: &mut Vec<Bucket>, b: &Bucket) {
    let found = day
        .iter_mut()
        .find(|d| d.starter == b.starter && d.project == b.project);
    let Some(d) = found else {
        day.push(Bucket {
            hour: None,
            ..b.clone()
        });
        return;
    };
    d.runs += b.runs;
    d.passed += b.passed;
    d.failed += b.failed;
    d.whole_ms += b.whole_ms;
    d.waited_ms += b.waited_ms;
    d.built_ms += b.built_ms;
    d.tested_ms += b.tested_ms;
    d.tests += b.tests;
    d.tests_unknown += b.tests_unknown;
    d.reused += b.reused;
    d.saved_ms += b.saved_ms;
    d.cpu_ms += b.cpu_ms;
    d.reserved_most = d.reserved_most.max(b.reserved_most);
    d.peak_most = d.peak_most.max(b.peak_most);
    d.waited_memory += b.waited_memory;
}

/// The habits of each starter over 1, 7, 30 and 92 days.
fn sums(days: &[Bucket]) -> Vec<StarterSums> {
    let mut all = Vec::new();
    for range in [1u32, 7, 30, 92] {
        for (starter, _) in STARTERS {
            let mine = days
                .iter()
                .filter(|b| b.starter == starter && b.age < range);
            let (runs, failed) = mine.fold((0, 0), |(r, f), b| (r + b.runs, f + b.failed));
            if runs == 0 {
                continue;
            }
            let agent = !matches!(starter, "person" | "ci");
            let (gap, green, each) = match starter {
                "Claude Code" => (240_000, 1.4, 9),
                "Codex" => (540_000, 2.6, 4),
                _ => (900_000, 2.0, 3),
            };
            let every = StarterSums {
                days: range,
                starter: starter.into(),
                narrowed: true,
                runs,
                failed,
                sessions: agent.then(|| runs.div_ceil(each)),
                runs_in_sessions: if agent { runs } else { 0 },
                gap_ms: agent.then_some(gap),
                to_green: (agent && failed > 0).then_some(green),
                everything: if starter == "Codex" {
                    runs / 3
                } else {
                    runs / 20
                },
                no_cache: runs / 40,
                args_unknown: 0,
                same_again: if starter == "Antigravity" {
                    runs / 4
                } else {
                    runs / 30
                },
            };
            // The story's buckets have no narrowed runs, so full runs only are the same sums.
            all.push(StarterSums {
                narrowed: false,
                ..every.clone()
            });
            all.push(every);
        }
    }
    all
}
