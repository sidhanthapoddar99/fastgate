//! Disk as a person sees it.

mod floor;
mod honest;
mod more;

use crate::testing::{Stage, blank, busy, committed, fresh, sample, story};
use fastgate_status::{Builds, DiskView, Disks, Part, Status};

fn disks(doc: &mut Status) -> &mut Disks {
    match &mut doc.disks {
        Some(Part::Read(disks)) => disks,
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

/// The cells of a row of the table, without its name.
fn numbers(screen: &str, name: &str) -> Vec<String> {
    let table = screen.lines().skip_while(|l| !l.contains("Who wrote"));
    let rows = table.map(|l| l.trim_start_matches([' ', '▌']));
    let mut rests = rows.filter_map(|l| l.strip_prefix(name));
    let rest = rests.find(|rest| rest.starts_with("  "));
    let rest = rest.unwrap_or_else(|| panic!("no row {name:?} in\n{screen}"));
    let cells = rest.split("  ").map(str::trim).filter(|c| !c.is_empty());
    cells.map(str::to_owned).collect()
}

#[test]
fn the_screens_are_as_committed() {
    let one = |doc: &Status, name: &str, size: (u16, u16)| {
        let name = format!("{name} {}x{}", size.0, size.1);
        (name, at(doc, "5", size))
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
            ("the whole disk 80x24".into(), at(&full, "5 end", (80, 24))),
            one(&honest::small(), "small projects", (80, 24)),
            (
                "after two days without a run 120x40".into(),
                at(&honest::after_a_rest(), "5 t t", (120, 40)),
            ),
        ],
    );
}

#[test]
fn the_projects_and_everything_else_add_up_to_the_whole_disk() {
    let screen = at(&story(), "5", (120, 40));
    for (column, whole) in [(0, 611.0), (1, 4870.0)] {
        let number = |name: &str| -> f64 {
            let text = &numbers(&screen, name)[column];
            let digit = |c: &char| c.is_ascii_digit() || *c == '.';
            let text: String = text.chars().filter(digit).collect();
            text.parse().expect("a number")
        };
        let parts = ["studio", "fastgate", "agent-ks", "cswap", "docs-site"];
        let sum: f64 = parts.into_iter().map(number).sum();
        assert_eq!(number("the whole disk"), whole);
        assert!((sum + number("everything else") - whole).abs() < 1.5);
    }
    assert!(line(&screen, " everything else ").contains("71%"));
}

#[test]
fn with_two_disks_no_share_is_worked_out() {
    let screen = at(&sample(), "5 end", (120, 40));
    let else_ = numbers(&screen, "everything else");
    assert!(else_[..2].iter().all(|n| n == "unknown"), "{else_:?}");
    assert!(!numbers(&screen, "studio").join(" ").contains('%'));
    assert!(line(&screen, "the whole of nvme0n1").contains("1,313 GB+"));
    let says = at(&sample(), "5 ?", (120, 40));
    assert!(
        says.contains("this machine uses more than one disk"),
        "{says}"
    );
}

#[test]
fn a_day_that_was_counted_in_part_is_at_least_and_gives_no_rest() {
    let mut doc = story();
    disk(&mut doc).days[2].partial = true;
    let screen = at(&doc, "5", (120, 40));
    assert_eq!(
        numbers(&screen, "the whole disk")[..2],
        ["611 GB", "4,870 GB+"]
    );
    assert_eq!(
        numbers(&screen, "everything else")[..2],
        ["~429 GB", "unknown"]
    );
    assert!(line(&screen, "   Thu ").contains("655 GB+"), "{screen}");
}

#[test]
fn a_disk_that_is_counted_later_than_the_runs_gives_no_rest() {
    let screen = at(&story(), "5", (120, 40));
    assert_eq!(numbers(&screen, "everything else")[2], "unknown");
    assert_eq!(numbers(&screen, "the whole disk")[2], "4,870 GB+");
    let says = at(&story(), "5 end up ?", (120, 40));
    assert!(says.contains("the disk is counted since 6 Dec"), "{says}");
}

#[test]
fn both_last_rows_stay_however_many_projects_there_are() {
    for keys in ["5", "5 end", "5 down down down down down down"] {
        let screen = at(&busy(), keys, (80, 24));
        assert!(screen.contains("everything else"), "{keys}\n{screen}");
        assert!(screen.contains("the whole disk"), "{keys}\n{screen}");
    }
}

#[test]
fn a_disk_says_its_wear_or_why_it_cannot() {
    let mut doc = story();
    if let Part::Read(wear) = &mut disk(&mut doc).wear {
        wear.percent_used = 104;
    }
    let screen = at(&doc, "5", (120, 40));
    assert!(screen.contains("! 104% used"), "{screen}");
    disk(&mut doc).wear = Part::Unknown {
        why: "udisks is not running".into(),
    };
    let screen = at(&doc, "5", (120, 40));
    assert!(screen.contains("udisks is not running"), "{screen}");
    assert!(!screen.contains("% used"), "{screen}");
}
