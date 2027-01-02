//! What a day wrote to the disk and to memory, what its reused passes would have written, and how
//! many of its builds had their files in RAM.

use super::*;
use crate::store::WRITTEN_SCHEMA;

const MB: u64 = 1_000_000;

/// The store's days, and its builds as `why: how many`.
fn days(dir: &Path) -> (Vec<DayRow>, Vec<String>) {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5)).expect("read");
    let read = read.expect("kept");
    let why = |b: &BuildDay| b.skipped.clone().unwrap_or_else(|| "in RAM".into());
    let builds = read.builds.iter();
    let builds = builds.map(|b| format!("{}: {}", why(b), b.builds));
    (read.days, builds.collect())
}

/// A run of `t` that wrote this to the disk and to memory, with its build in RAM or not.
fn ran(id: &str, at: i64, disk: u64, ram: Option<u64>) -> Command {
    let mut c = command(id, at);
    let mut t = cost("t", Ok(disk));
    t.ram_bytes = ram;
    match ram {
        Some(1..) => t.placement = Some(("ram".into(), None)),
        _ => t.ram_skipped = ram.map(|_| "the budget is full".into()),
    }
    c.targets.push(t);
    c
}

fn reusing(id: &str, at: i64, target: &str) -> Command {
    let mut c = command(id, at);
    c.reused = vec![Reused {
        target: target.into(),
        origin: "earlier".into(),
        saved: None,
        saved_bytes: None,
    }];
    c
}

#[test]
fn a_day_adds_up_what_went_to_memory_and_says_how_many_runs_lack_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    keep(&mut store, &ran("ram", NOON, 2, Some(40)));
    keep(&mut store, &ran("disk", NOON + 1, 30, Some(0)));
    let (found, builds) = days(dir.path());
    let sums = |d: &DayRow| (d.write_bytes, d.ram_bytes, d.ram_unknown);
    assert_eq!(found.iter().map(sums).collect::<Vec<_>>(), [(32, 40, 0)]);
    assert_eq!(builds, ["in RAM: 1", "the budget is full: 1"]);

    keep(&mut store, &ran("silent", NOON + 2, 5, None));
    let (found, builds) = days(dir.path());
    assert_eq!(sums(&found[0]), (37, 40, 1), "one run did not say");
    assert_eq!(builds.len(), 2, "and is no build that is counted");
}

#[test]
fn a_reused_pass_saves_the_middle_of_what_its_last_ten_passes_wrote() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    // The oldest two are past the ten, and a failed or a narrowed run is no whole pass.
    for (n, disk) in [900, 900, 1, 2, 3, 4, 5, 6, 7, 8, 9, 50].iter().enumerate() {
        let ran = ran(&format!("r{n}"), NOON + n as i64, disk * MB, Some(MB));
        keep(&mut store, &ran);
    }
    let mut red = ran("red", NOON + 20, 800 * MB, Some(0));
    red.targets[0].status = "failed".into();
    let mut some = ran("some", NOON + 21, 800 * MB, Some(0));
    some.filter = Some("one".into());
    keep(&mut store, &red);
    keep(&mut store, &some);
    keep(&mut store, &reusing("again", NOON + 30, "t"));
    keep(&mut store, &reusing("first", NOON + 31, "never-ran"));

    let (found, _) = days(dir.path());
    let of = |target: &str| {
        let day = found.iter().find(|d| d.target == target && !d.narrowed);
        let day = day.expect("its day");
        (day.reused, day.saved_bytes, day.saved_bytes_unknown)
    };
    assert_eq!(of("t"), (1, 6 * MB + MB / 2, 0), "5.5 MB and 1 MB of RAM");
    assert_eq!(of("never-ran"), (1, 0, 1), "unknown, and not zero");
}

#[test]
fn what_an_older_build_adds_to_a_day_is_unknown_and_not_zero() {
    let dir = tempfile::tempdir().expect("temp");
    keep(&mut open(dir.path()), &ran("new", NOON, 2, Some(40)));
    let steps = MIGRATIONS.split_at(WRITTEN_SCHEMA as usize - 1).0;
    let path = dir.path().join("store.sqlite");
    let mut older = Store::open_at(&path, steps).expect("an older build");
    keep(&mut older, &ran("old", NOON + 1, 3, Some(7)));
    keep(&mut older, &reusing("again", NOON + 2, "t"));
    let (found, builds) = days(dir.path());
    let day = &found[0];
    assert_eq!((day.runs, day.ram_bytes, day.ram_unknown), (2, 40, 1));
    assert_eq!((day.saved_bytes, day.saved_bytes_unknown), (0, 1));
    assert_eq!(builds, ["in RAM: 1"]);
}

#[test]
fn an_older_fastgate_can_read_and_write_after_recipe_days_are_added() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let old = &MIGRATIONS[..crate::store::RECIPE_CACHE_SCHEMA as usize - 1];
    let minimum = Store::open_at(&path, old).unwrap().schema().unwrap().oldest;
    let record = |id: &str, at, totals| {
        let mut store = open(dir.path());
        let cmd = ran(id, at, 5, None);
        record_ended(
            &mut store,
            Ended {
                command: Some(&cmd),
                recipe_cache: totals,
                ..Ended::default()
            },
        )
        .unwrap();
    };
    record(
        "first",
        NOON,
        RecipeTotals {
            in_ram: 1,
            on_disk: 1,
            ram_bytes: 1024,
            unknown: 0,
        },
    );
    {
        let mut pinned =
            Store::open_at(&path, old).expect("pinned fastgate opens the upgraded store");
        let schema = pinned.schema().unwrap();
        assert_eq!(schema.oldest, minimum);
        assert_eq!(schema.written, crate::store::RECIPE_CACHE_SCHEMA);
        keep(&mut pinned, &ran("older", NOON + 1, 23, Some(56)));
    }
    let reader = Reader::open(&path, old).unwrap();
    let from_old = read(&reader, NOW, (Listing::all(10), 5)).unwrap().unwrap();
    assert_eq!(from_old.kept, 2);
    assert_eq!(from_old.days[0].ram_bytes, 56);
    drop(reader);
    record(
        "next",
        NOON + 2,
        RecipeTotals {
            in_ram: 1,
            unknown: 1,
            ..RecipeTotals::default()
        },
    );
    let reader = Reader::open(&path, MIGRATIONS).unwrap();
    let now = read(&reader, NOW, (Listing::all(10), 5)).unwrap().unwrap();
    assert_eq!(now.recipe_cache.len(), 1);
    assert_eq!(
        now.recipe_cache[0].totals,
        RecipeTotals {
            in_ram: 2,
            on_disk: 1,
            ram_bytes: 1024,
            unknown: 1
        }
    );
    assert_eq!(now.builds.len(), 1, "only the separate Cargo build");
}
