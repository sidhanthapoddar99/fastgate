//! Disk as a person sees it.

mod floor;
mod honest;
mod more;
mod saved;

use crate::testing::{Stage, blank, busy, committed, fresh, sample, story};
use fastgate_status::{Builds, DiskView, Disks, Part, Status};

fn disks(doc: &mut Status) -> &mut Disks {
    match &mut doc.disks {
        Part::Read(disks) => disks,
        _ => panic!("the story has disks"),
    }
}

fn disk(doc: &mut Status) -> &mut DiskView {
    &mut disks(doc).disks[0]
}

fn builds(doc: &mut Status) -> &mut Builds {
    match &mut doc.analytics {
        Part::Read(analytics) => match &mut analytics.builds {
            Part::Read(builds) => builds,
            _ => panic!("the story has build folders"),
        },
        _ => panic!("the story has analytics"),
    }
}

fn at(doc: &Status, keys: &str, (width, height): (u16, u16)) -> String {
    let mut s = Stage::new(doc.clone());
    s.styled(width, height);
    s.press(keys);
    s.screen(width, height)
}

fn line<'a>(screen: &'a str, with: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(with));
    found.unwrap_or_else(|| panic!("no line with {with:?} in\n{screen}"))
}

/// So wide that the table has a column for every range, and the detail its sentence on its top
/// edge.
const WIDE: (u16, u16) = (240, 50);

/// The cells of a row of the table from what it wrote to the SSD on: without its name and the sum
/// of both places.
fn numbers(screen: &str, name: &str) -> Vec<String> {
    cells(screen, name).split_off(1)
}

/// The cells of a row of the table, without its name.
fn cells(screen: &str, name: &str) -> Vec<String> {
    let table = screen.lines().skip_while(|l| !l.contains("WHO WROTE"));
    let rest = table.flat_map(|l| row_rest(l, name)).next();
    let rest = rest.unwrap_or_else(|| panic!("no row {name:?} in\n{screen}"));
    let cells = rest.split("  ").map(str::trim).filter(|c| !c.is_empty());
    cells.map(str::to_owned).collect()
}

/// What follows `name` at the start of a row of a box, up to the box's edge.
fn row_rest<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let starts = |at: usize| {
        // A project's name follows its dot; the other rows keep the dot's place blank.
        ["│ ", "│▌", "● ", "│   ", "│▌  "]
            .iter()
            .any(|edge| line[..at].ends_with(edge))
    };
    let mut found = line
        .match_indices(name)
        .map(|(at, _)| at)
        .filter(|at| starts(*at));
    let rest =
        found.find_map(|at| Some(&line[at + name.len()..]).filter(|r| r.starts_with("  ")))?;
    rest.split('│').next()
}

#[test]
fn disk_storage_gives_one_preview_and_never_promises_an_unknown_size() {
    let screen = at(&story(), "6", WIDE);
    assert!(screen.contains("Project storage"), "{screen}");
    let small = at(&story(), "6", (80, 24));
    // A short window has one line for the box, so the list keeps a row for most projects.
    assert!(small.contains("Space fine · 429 GB free"), "{small}");
    assert!(small.contains("lumen"), "{small}");
    assert!(screen.contains("Nothing to do"), "{screen}");
    assert!(!screen.contains("fastgate projects remove "));
    assert!(!screen.contains("--apply"));
    let mut doc = story();
    disks(&mut doc)
        .folders
        .iter_mut()
        .for_each(|f| f.free = None);
    let screen = at(&doc, "6", WIDE);
    assert!(screen.contains("Space unknown"), "{screen}");
}

#[test]
fn the_screens_are_as_committed() {
    let one = |doc: &Status, name: &str, size: (u16, u16)| {
        let name = format!("{name} {}x{}", size.0, size.1);
        (name, at(doc, "6", size))
    };
    let full = story();
    committed(
        "disk",
        &[
            one(&full, "story", (80, 24)),
            one(&full, "story", (120, 40)),
            one(&full, "story", (160, 48)),
            one(&sample(), "two disks", (120, 40)),
            one(&blank(), "blank", (80, 24)),
            one(&fresh(), "fresh", (80, 24)),
            ("the whole disk 80x24".into(), at(&full, "6 end", (80, 24))),
            ("one project 80x24".into(), at(&full, "6 >harbor", (80, 24))),
            (
                "one project 120x40".into(),
                at(&full, "6 >harbor", (120, 40)),
            ),
            (
                "one project 160x48".into(),
                at(&full, "6 >harbor", (160, 48)),
            ),
            one(&honest::small(), "small projects", (80, 24)),
            (
                "after two days without a run 120x40".into(),
                at(&honest::after_a_rest(), "6", (120, 40)),
            ),
        ],
    );
}

#[test]
fn the_projects_and_everything_else_add_up_to_the_whole_disk() {
    let screen = at(&story(), "6", WIDE);
    for (column, whole) in [(0, 611.0), (1, 4870.0)] {
        let number = |name: &str| -> f64 {
            let text = &numbers(&screen, name)[column];
            let digit = |c: &char| c.is_ascii_digit() || *c == '.';
            let text: String = text.chars().filter(digit).collect();
            text.parse().expect("a number")
        };
        let parts = ["harbor", "fastgate", "notebook", "lumen", "docs-site"];
        let sum: f64 = parts.into_iter().map(number).sum();
        assert_eq!(number("the whole disk"), whole);
        assert!((sum + number("everything else") - whole).abs() < 1.5);
    }
    assert!(line(&screen, "│   everything else ").contains("71%"));
}

#[test]
fn with_two_disks_no_share_is_worked_out() {
    let screen = at(&sample(), "6 end", WIDE);
    let else_ = numbers(&screen, "everything else");
    assert!(else_[..2].iter().all(|n| n == "unknown"), "{else_:?}");
    // The fixture of the status document names its project so.
    let harbor = numbers(&screen, "harbor");
    let shares = harbor.iter().filter(|cell| cell.contains('%'));
    assert_eq!(shares.count(), 1, "only what was cached: {harbor:?}");
    assert!(line(&screen, "the whole of nvme0n1").contains("1,313 GB+"));
    let says = at(&sample(), "6 ?", (120, 40));
    assert!(
        says.contains("this machine uses more than one disk"),
        "{says}"
    );
}

#[test]
fn a_day_that_was_counted_in_part_is_at_least_and_gives_no_rest() {
    let mut doc = story();
    disk(&mut doc).days[2].partial = true;
    let screen = at(&doc, "6", WIDE);
    assert_eq!(
        numbers(&screen, "the whole disk")[..2],
        ["611 GB", "4,870 GB+"]
    );
    assert_eq!(
        numbers(&screen, "everything else")[..2],
        ["~429 GB", "unknown"]
    );
    assert!(honest::day(&screen, "Thu").contains("655 GB+"), "{screen}");
}

#[test]
fn a_disk_that_is_counted_later_than_the_runs_gives_no_rest() {
    let mut doc = story();
    disk(&mut doc).days.retain(|day| day.age < 5);
    let screen = at(&doc, "6", WIDE);
    assert_eq!(numbers(&screen, "everything else")[1], "unknown");
    let says = at(&doc, "6 end up ?", (120, 40));
    assert!(says.contains("the disk is counted since 8 Dec"), "{says}");
}

#[test]
fn both_last_rows_are_in_view_or_said_however_many_projects_there_are() {
    for keys in ["6", "6 end", "6 down down down down down down"] {
        let screen = at(&busy(), keys, (80, 24));
        let both = ["everything else", "the whole disk"];
        let shown = both.iter().all(|row| screen.contains(row));
        assert!(
            shown || screen.contains("↓ This disk 2"),
            "{keys}\n{screen}"
        );
    }
    assert!(at(&busy(), "6", (80, 40)).contains("the whole disk"));
}

#[test]
fn a_disk_says_its_wear_or_why_it_cannot() {
    let mut doc = story();
    if let Part::Read(wear) = &mut disk(&mut doc).wear {
        wear.percent_used = 104;
    }
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("! 104% used"), "{screen}");
    disk(&mut doc).wear = Part::Unknown {
        why: "udisks is not running".into(),
    };
    let screen = at(&doc, "6", WIDE);
    assert!(screen.contains("udisks is not running"), "{screen}");
    assert!(!screen.contains("% used"), "{screen}");
}
