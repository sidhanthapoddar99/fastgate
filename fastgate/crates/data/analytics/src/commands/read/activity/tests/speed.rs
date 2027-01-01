//! How a store as full as a busy machine keeps it fills through the writer, and how long the reads
//! of it take. Run it on purpose, in a release build, on a machine that runs nothing else:
//! `FG_SPEED_COMMANDS=1840000 cargo test --release -p fastgate-analytics store_speed -- --ignored
//! --nocapture`. Without the variable it writes 50,000 commands.

use super::{DAY, MINUTE, NOW, agent, command, measured, midnight, reader, store, unmeasured};
use crate::commands::read::activity::activity;
use crate::commands::{
    Anchor, By, Cause, Command, Failed, Find, Listing, Reused, WindowAsk, read, window,
};
use fastgate_base::starter::Starter;
use std::time::{Duration, Instant};

/// Commands written in one transaction while the store fills.
const BATCH: i64 = 10_000;

/// Command `n` of a busy day: six projects, two agents with sessions, a person and a script, most
/// agent runs narrowed, a failure in one of four with a cause out of 300, and a reuse in one of
/// ten.
fn busy(n: i64, started_ms: i64) -> Command {
    let small = |m: i64| usize::try_from(n % m).expect("small");
    let mut c = command(&format!("c{n}"), started_ms);
    c.project = format!("p{}", n % 6);
    c.started_by = match n % 10 {
        0 => Starter::Person,
        1 => Starter::Script,
        2..=5 => agent(&format!("s{}", n / 40)),
        _ => Starter::Agent {
            name: "Codex".into(),
            session: Some(format!("x{}", n / 30)),
        },
    };
    let narrowed = n % 10 > 1 && n % 7 != 0;
    c.filter = narrowed.then(|| format!("--filter m{}", n % 23));
    c.exit = [0, 1, 0, 0, 0, 1, 2, 0, 130, 0, 0, 1][small(12)];
    c.commit = Some(format!("k{}", n / 9));
    c.whole = Duration::from_millis(u64::try_from(2_000 + (n * 7_919) % 90_000).expect("small"));
    c.targets.push(measured("t1"));
    if n % 4 == 0 {
        c.targets.push(unmeasured(&format!("t{}", 2 + n % 3)));
    }
    if n % 10 == 3 {
        c.reused = vec![Reused {
            target: "t1".into(),
            origin: "o".into(),
            saved: Some(Duration::from_secs(4)),
            saved_bytes: None,
        }];
    }
    if c.exit == 1 {
        c.failures.push(Failed {
            cause: Cause {
                target: "t1".into(),
                location: Some(format!("src/m{}.rs:{}:5", n % 30, n % 300)),
                lines: vec![format!("assertion {} failed", n % 300)],
            },
            case_id: format!("case{}", n % 50),
            status: "failed".into(),
            why: Some("failed".into()),
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: None,
            log: None,
        });
    }
    c
}

fn commands() -> i64 {
    std::env::var("FG_SPEED_COMMANDS").map_or(50_000, |n| n.parse().expect("a count"))
}

/// Times `f` seven times: the fastest, the median and the slowest.
fn seven<T>(mut f: impl FnMut() -> T) -> (T, [Duration; 3]) {
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..7 {
        let began = Instant::now();
        last = Some(f());
        times.push(began.elapsed());
    }
    times.sort();
    (last.expect("seven runs"), [times[0], times[3], times[6]])
}

#[test]
#[ignore = "a measure, run on purpose in a release build"]
fn store_speed() {
    let count = commands();
    let dir = tempfile::tempdir().expect("temp");
    let mut store = store(dir.path());
    let first = midnight() - 91 * DAY + MINUTE;
    let step = (NOW - first) / count;
    let began = Instant::now();
    for from in (0..count).step_by(usize::try_from(BATCH).expect("small")) {
        store
            .batch(|tx| {
                for n in from..(from + BATCH).min(count) {
                    crate::commands::write::insert_command(
                        tx,
                        &busy(n, first + n * step),
                        u32::MAX,
                    )?;
                }
                Ok(())
            })
            .expect("written");
    }
    let written = began.elapsed();
    drop(store);
    let file = std::fs::metadata(dir.path().join("store.sqlite")).map_or(0, |m| m.len());
    eprintln!(
        "{count} commands written in {written:?}, {:?} each; file {} MB",
        written / u32::try_from(count).expect("small"),
        file / 1_000_000
    );
    let reader = reader(dir.path());
    let (activity, analytics) = seven(|| activity(&reader, NOW, 90).expect("read").expect("kept"));
    eprintln!(
        "analytics read (fastest, median, slowest): {analytics:?}; {} hour and {} day buckets",
        activity.hours.len(),
        activity.days.len()
    );
    let (kept, commands) = seven(|| {
        let read = read(&reader, NOW, (Listing::all(1_000), 0)).expect("read");
        read.expect("kept")
    });
    eprintln!(
        "commands read without causes: {commands:?}; {} listed, {} command days, {} target days",
        kept.commands.len(),
        kept.command_days.len(),
        kept.days.len()
    );
    // As many causes as the live view reads each time the store changes.
    let (causes, read_causes) = seven(|| {
        let read = read(&reader, NOW, (Listing::all(0), 100)).expect("read");
        read.expect("kept")
    });
    eprintln!(
        "commands read with 100 causes: {read_causes:?}; {} causes",
        causes.causes.len()
    );
    windows(&reader);
    // Past the most buckets a view is sent, the oldest days are left out of the activity.
    if activity.days.len() < crate::commands::MOST_BUCKETS {
        let runs: u64 = activity.days.iter().map(|b| b.sums.runs).sum();
        assert_eq!(runs, u64::try_from(count).expect("small"));
    }
}

/// The list of one project's runs of the last 30 days, read in windows.
fn windows(reader: &crate::Reader) {
    let mut ask = WindowAsk {
        project: Some("p0".into()),
        since_ms: NOW - 30 * DAY,
        by: By::Started,
        largest_first: true,
        find: Vec::new(),
        anchor: Anchor::Top,
        around: 100,
        narrowed: true,
        without: Vec::new(),
    };
    let (top, took) = seven(|| window(reader, NOW, &ask).expect("read").expect("kept"));
    eprintln!(
        "window from the top by start: {took:?}; {} of {}",
        top.runs.len(),
        top.total
    );
    let half = usize::try_from(top.total / 2).expect("small");
    let mut middle = ask.clone();
    middle.anchor = Anchor::Bottom;
    let bottom = window(reader, NOW, &middle).expect("read").expect("kept");
    middle.anchor = Anchor::Run(bottom.runs[0].id.clone());
    let (_, took) = seven(|| window(reader, NOW, &middle).expect("read").expect("kept"));
    eprintln!("window about a run near the bottom by start: {took:?}; {half} is half");
    ask.by = By::Whole;
    let (_, took) = seven(|| window(reader, NOW, &ask).expect("read").expect("kept"));
    eprintln!("window from the top by whole time: {took:?}");
    ask.by = By::Started;
    ask.find = vec![Find {
        word: "t1".into(),
        worktrees: Vec::new(),
    }];
    let (found, took) = seven(|| window(reader, NOW, &ask).expect("read").expect("kept"));
    eprintln!(
        "window from the top finding t1: {took:?}; {} found",
        found.total
    );
}

/// Scrolls the whole list of a copy of a real store from the newest run to the oldest, a window
/// at a time, as a person holding the down key asks: run it on purpose, in a release build, with
/// `FG_SPEED_STORE` naming the folder that holds `store.sqlite`.
#[test]
#[ignore = "a measure, run on purpose on a copy of a store"]
fn scroll_speed() {
    let dir = std::path::PathBuf::from(std::env::var("FG_SPEED_STORE").expect("a store's folder"));
    let reader = reader(&dir);
    let now = i64::try_from(fastgate_base::time::now_ms()).expect("a time");
    let mut ask = WindowAsk {
        project: None,
        since_ms: 0,
        by: By::Started,
        largest_first: true,
        find: Vec::new(),
        anchor: Anchor::Top,
        around: 100,
        narrowed: true,
        without: Vec::new(),
    };
    let (mut windows, mut slowest, began) = (0, Duration::ZERO, Instant::now());
    loop {
        let asked = Instant::now();
        let w = window(&reader, now, &ask).expect("read").expect("kept");
        slowest = slowest.max(asked.elapsed());
        windows += 1;
        let read = usize::try_from(w.offset).expect("small") + w.runs.len();
        if read >= usize::try_from(w.total).expect("small") {
            eprintln!(
                "{} runs scrolled in {windows} windows: {:?} in all, slowest {slowest:?}",
                w.total,
                began.elapsed()
            );
            break;
        }
        ask.anchor = Anchor::Run(w.runs.last().expect("a run").id.clone());
    }
}
