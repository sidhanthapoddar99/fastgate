//! A number that is a floor is never rounded up, and no large number is cut.

use super::honest::{commands, day, small, title};
use super::{WIDE, at, builds, disk, line, numbers};
use crate::testing::{NOW, story};
use fastgate_status::Status;

/// The bytes of one project on one day, `of` its target runs unmeasured.
fn one_floor(bytes: u64, missing: u64) -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    c.targets
        .retain(|d| d.age == 0 && d.project.starts_with("harbor"));
    c.targets.truncate(1);
    let day = &mut c.targets[0];
    (day.runs, day.reused) = (4, 0);
    (day.write_bytes, day.write_unknown) = (bytes, missing);
    (day.ram_bytes, day.saved_bytes) = (0, 0);
    doc
}

#[test]
fn the_same_bytes_read_the_same_in_the_title_the_row_and_the_day() {
    for (bytes, missing, title_says, cell) in [
        (211_779_584, 1, "at least 211 MB", "211 MB+"),
        (211_779_584, 0, "wrote 211 MB", "211 MB"),
        (2_980_000_000, 1, "at least 2.9 GB", "2.9 GB+"),
        (99_970_000_000, 1, "at least 99.9 GB", "99.9 GB+"),
        (344_900_000_000, 1, "at least 344 GB", "344 GB+"),
    ] {
        let doc = one_floor(bytes, missing);
        let screen = at(&doc, "6 home", WIDE);
        assert!(title(&screen).contains(title_says), "{screen}");
        assert_eq!(numbers(&screen, "harbor")[0], cell, "{screen}");
        let cells = day(&screen, "Today").split("  ").map(str::trim);
        let cells: Vec<&str> = cells.filter(|c| !c.is_empty()).collect();
        // The project's own after the day, and those of every run after its split.
        assert_eq!([cells[1], cells[5]], [cell, cell], "{screen}");
    }
}

#[test]
fn a_share_that_is_a_floor_is_not_rounded_up() {
    // 954.9 of 4,870 GB is 19.6 %.
    let floor = numbers(&at(&one_floor(954_900_000_000, 1), "6", WIDE), "harbor");
    assert!(floor.iter().any(|cell| cell.ends_with("19%+")), "{floor:?}");
    let exact = numbers(&at(&one_floor(954_900_000_000, 0), "6", WIDE), "harbor");
    assert!(exact.iter().any(|cell| cell.ends_with("20%")), "{exact:?}");
}

/// A disk that takes 100 TB in a week, beside small projects and beside large ones.
#[test]
fn no_number_of_the_whole_disk_is_cut() {
    for mut doc in [small(), story()] {
        for floor in [false, true] {
            for day in &mut disk(&mut doc).days {
                day.bytes = 14_290_000_000_000 - u64::from(day.age) * 720_000_000_000;
                day.partial = floor;
            }
            for size in [(80, 20), (80, 24), (100, 30), WIDE, (160, 48), (200, 60)] {
                for keys in ["6", "6 end", "6 >harbor", "6 >harbor t", "6 >harbor t t"] {
                    let screen = at(&doc, keys, size);
                    let signs: Vec<char> = screen.chars().collect();
                    let cut = signs
                        .windows(2)
                        .any(|pair| pair[1] == '…' && (pair[0].is_ascii_digit() || pair[0] == ','));
                    assert!(!cut, "{keys} at {size:?}\n{screen}");
                }
            }
        }
    }
    // Just under the step to TB is the longest text of all.
    let mut doc = small();
    let days = disk(&mut doc).days.iter_mut();
    days.for_each(|day| day.bytes = 9_999_999_999_999 / 7);
    let screen = at(&doc, "6 end", (80, 24));
    assert!(
        line(&screen, "│   everything else ").contains("~9,999 GB "),
        "{screen}"
    );
}

#[test]
fn a_share_never_passes_its_whole() {
    // The first run ever wrote before the disk was read, which is at its end.
    let mut first = one_floor(601_000_000, 0);
    let count = disk(&mut first);
    count.days.truncate(1);
    (count.days[0].bytes, count.days[0].since_ms) = (900_000_000, NOW - 60_000);
    let c = commands(&mut first);
    c.runs.truncate(1);
    c.runs[0].started_ms = NOW - 64_500;
    c.oldest_ms = Some(NOW - 64_500);
    // The disk is counted since midnight, and still it took less than the runs.
    let mut less = story();
    let days = disk(&mut less).days.iter_mut();
    days.for_each(|day| day.bytes = 12_000_000);
    for (doc, few, why) in [
        (
            first,
            "share unknown: first day",
            "the disk is counted since",
        ),
        (
            less,
            "share unknown: over 100%",
            "the runs count more than the whole disk took",
        ),
    ] {
        let screen = at(&doc, "6 home", WIDE);
        assert!(screen.contains(few), "{screen}");
        let shares = line(&screen, "▌● harbor").matches('%').count();
        assert_eq!(shares, 1, "only what was cached\n{screen}");
        assert_eq!(numbers(&screen, "everything else")[0], "unknown");
        let says = at(&doc, "6 home ?", WIDE);
        assert!(says.contains(why), "{says}");
    }
}

#[test]
fn what_was_not_measured_is_not_added_up_as_0() {
    let mut doc = story();
    let c = commands(&mut doc);
    let mut one = c.targets.iter().find(|d| d.project.starts_with("harbor"));
    let one = one.take().expect("a day of harbor").clone();
    c.targets.retain(|d| !d.project.starts_with("harbor"));
    for n in 0..30 {
        let mut day = one.clone();
        day.target = format!("suite-{n}");
        (day.runs, day.reused) = (2, 0);
        (day.write_bytes, day.write_unknown) = (0, 2);
        c.targets.push(day);
    }
    let tree = builds(&mut doc).worktrees.iter();
    let mut tree = tree.filter(|w| w.worktree.to_string_lossy().contains("harbor"));
    let tree = tree.next().expect("a folder of harbor").clone();
    for n in 0..30 {
        let mut more = tree.clone();
        more.worktree = format!("/home/dev/projects/harbor/.worktrees/old-{n}").into();
        more.bytes = None;
        builds(&mut doc).worktrees.push(more);
    }
    let screen = at(&doc, "6 / harbor enter", WIDE);
    let targets = line(&screen, "│ By check  ");
    assert!(targets.contains("more, unknown together"), "{screen}");
    // One folder that was measured makes the others' sum a floor.
    let folders = line(&screen, "│ Folders  ");
    assert!(folders.contains(" GB+ together"), "{screen}");
    let some = commands(&mut doc).targets.iter_mut();
    some.filter(|d| d.target.starts_with("suite-"))
        .for_each(|d| (d.write_bytes, d.write_unknown) = (3_000_000_000, 1));
    let screen = at(&doc, "6 / harbor enter", WIDE);
    let targets = line(&screen, "│ By check  ");
    assert!(targets.contains(" GB+ together"), "{screen}");
}
