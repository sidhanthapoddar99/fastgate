//! Build folders, gaps, keys and the first days.

use super::{WIDE, at, builds, disk, disks, line, numbers};
use crate::pages::Page;
use crate::testing::{Stage, sample, story};
use fastgate_status::{Part, Status, WorktreeBuild};

#[test]
fn a_folder_without_a_known_size_makes_the_sum_a_floor() {
    let mut doc = story();
    let slot = builds(&mut doc).worktrees.iter_mut();
    let slot = slot.filter(|w| w.worktree.ends_with("harbor/.worktrees/slot-1"));
    slot.for_each(|w| w.bytes = None);
    builds(&mut doc)
        .unknown
        .push("slot-1/target: no right to read it".into());
    let screen = at(&doc, "6 home", WIDE);
    assert_eq!(numbers(&screen, "harbor").last().unwrap(), "! 117 GB+");
    assert!(
        line(&screen, "│ Folders ").contains("slot-1 unknown"),
        "{screen}"
    );
    assert!(screen.contains("213 GB+"));
    let says = at(&doc, "6 ?", (120, 40));
    assert!(
        says.contains("slot-1/target: no right to read it"),
        "{says}"
    );
}

#[test]
fn a_folder_is_unused_only_when_nothing_runs_or_waits_there() {
    let unused = "! slot-4 31 GB unused for 9 days";
    assert!(at(&story(), "6 home", (80, 24)).contains(unused));
    let mut doc = story();
    let Part::Read(queue) = &mut doc.queue else {
        panic!("the story has a queue");
    };
    queue.waiting[0].worktree = "/home/dev/projects/harbor/.worktrees/slot-4".into();
    let screen = at(&doc, "6 home", (120, 40));
    assert!(!screen.contains("unused"), "{screen}");
    // Without the queue nobody knows what runs there.
    doc.queue = Part::Unknown {
        why: "the queue is locked".into(),
    };
    let screen = at(&doc, "6 home", (120, 40));
    assert!(!screen.contains("unused"), "{screen}");
}

#[test]
fn a_folder_of_no_known_project_has_a_row_of_its_own() {
    let mut doc = story();
    builds(&mut doc).worktrees.push(WorktreeBuild {
        project: None,
        worktree: "/home/dev/old/thing".into(),
        bytes: Some(12_000_000_000),
    });
    let screen = at(&doc, "6 / known enter", WIDE);
    let row = numbers(&screen, "no project known");
    assert_eq!(
        (row[0].as_str(), row.last().unwrap().as_str()),
        ("—", "! 12 GB")
    );
    assert!(screen.contains("unused for 13+ days"), "{screen}");
}

fn gap(why: &str, none: bool) -> (Status, Status, Status) {
    fn part<T>(why: &str, none: bool) -> Part<T> {
        let why = why.to_owned();
        if none {
            Part::None { why }
        } else {
            Part::Unknown { why }
        }
    }
    let mut docs = (story(), story(), story());
    docs.0.commands = part(why, none);
    docs.1.disks = part(why, none);
    docs.2.analytics = part(why, none);
    docs
}

#[test]
fn each_key_number_says_what_is_missing() {
    for (why, none, value) in [
        ("it is locked", false, "unknown"),
        ("no run so far", true, "none yet"),
        (fastgate_status::NOT_READ, false, "reading"),
    ] {
        let (runs, disk, folders) = gap(why, none);
        let tiles = [
            (&runs, "Today, fastgate"),
            (&disk, "Today, whole disk"),
            (&folders, "Build folders"),
        ];
        for (doc, tile) in tiles {
            let screen = at(doc, "6", (120, 40));
            let mut lines = screen.lines();
            let top = lines.find(|l| l.contains(tile)).expect("the key numbers");
            let from = top
                .split(&format!("╭ {tile}"))
                .next()
                .map(|l| l.chars().count());
            let from = from.expect("the tile's edge");
            let values = lines.next().expect("the tile's number");
            let cell: String = values.chars().skip(from).take(20).collect();
            assert!(cell.contains(value), "{why}: {cell:?}\n{screen}");
        }
    }
}

#[test]
fn help_gives_the_reason_of_every_unknown_of_the_row() {
    let says = at(&story(), "6 home ?", (120, 40));
    assert!(says.contains("check runs were not measured"), "{says}");
    let says = at(&sample(), "6 end up ?", (120, 40));
    assert!(
        says.contains("this machine uses more than one disk"),
        "{says}"
    );
    let mut doc = story();
    doc.analytics = Part::Unknown {
        why: "the folders are locked".into(),
    };
    let says = at(&doc, "6 ?", (120, 40));
    assert!(says.contains("the folders are locked"), "{says}");
}

#[test]
fn in_the_first_days_no_column_repeats_another() {
    let screen = at(&sample(), "6", WIDE);
    assert_eq!(
        line(&screen, "WHO WROTE").matches("2 DAYS").count(),
        2,
        "{screen}"
    );
    // Nothing was counted before the first day, and that is not nothing written.
    assert!(super::honest::day(&screen, "Tue").contains('—'), "{screen}");
}

#[test]
fn enter_opens_a_project_and_then_the_runs_of_a_worktree_or_a_check() {
    let mut s = Stage::new(story());
    s.press("6 home enter");
    assert_eq!(
        (s.app().page, s.app().scope.project().is_some()),
        (Page::Disk, true)
    );
    for (find, with) in [("slot-3", "slot-3"), ("vector", "vector")] {
        s.press(&format!("/ {find} enter enter"));
        assert_eq!(s.app().page, Page::Runs);
        assert_eq!(s.app().state().find, with);
        s.press("esc esc");
        assert_eq!(s.app().page, Page::Disk);
    }
    let mut s = Stage::new(story());
    s.press("6 end enter");
    assert_eq!((s.app().page, s.app().scope.opened()), (Page::Disk, false));
}

#[test]
fn c_copies_the_command_for_the_space_where_there_is_one() {
    let mut s = Stage::new(story());
    s.press("6 c");
    assert!(s.screen(120, 40).contains("Nothing to do"));
    let mut doc = story();
    let level = Some(fastgate_status::SpaceLevel::Watch);
    let home = disks(&mut doc)
        .folders
        .iter_mut()
        .find(|f| f.what == "home")
        .unwrap();
    home.level = level;
    let storage = builds(&mut doc)
        .storage
        .as_mut()
        .unwrap()
        .read_mut()
        .unwrap();
    storage.level = level;
    let first = &mut storage.projects[0];
    let command = format!("fastgate cache prune --project {}", first.project);
    first.command = Some(command.clone());
    // On the project's row, and on any row inside it.
    for keys in ["6 home c", "6 home enter down c"] {
        let mut s = Stage::new(doc.clone());
        s.press(keys);
        assert!(s.screen(120, 40).contains(&command), "{keys}");
        assert!(format!("{:?}", s.did).contains(&command), "{keys}");
    }
}

#[test]
fn the_worktrees_and_the_checks_of_a_project_each_add_up_to_it() {
    let screen = at(&story(), "6 >harbor", (300, 50));
    let gb = |name: &str| -> f64 {
        let text = numbers(&screen, name)[1].clone();
        let digit = |c: &char| c.is_ascii_digit() || *c == '.';
        text.chars()
            .filter(digit)
            .collect::<String>()
            .parse()
            .unwrap()
    };
    let sum = |names: &[&str]| names.iter().map(|name| gb(name)).sum::<f64>();
    let trees = sum(&["slot-1", "slot-2", "slot-3", "slot-4"]);
    let checks = sum(&["api", "web", "db-migrations", "vector", "lint"]);
    assert!((trees - 902.0).abs() < 4.0, "{trees}\n{screen}");
    assert!((checks - 902.0).abs() < 4.0, "{checks}\n{screen}");
    // A worktree without a run stands there for its folder.
    assert_eq!(numbers(&screen, "slot-4").last().unwrap(), "! 31 GB");
    for other in ["notebook", "This disk"] {
        assert!(!screen.contains(other), "{other}\n{screen}");
    }
}

#[test]
fn counting_that_began_after_midnight_says_since_when() {
    let mut doc = story();
    disk(&mut doc).days[0].since_ms += 33_000_000;
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("since 09:10"), "{screen}");
    disks(&mut doc).disks[0].days.clear();
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("not counted yet"), "{screen}");
}
