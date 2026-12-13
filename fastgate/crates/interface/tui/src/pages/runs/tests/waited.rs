//! The mark and the usual time of runs that stood in line.

use super::{FULL, SMALL, WIDE, commands, says, screen};
use crate::pages::opened::tests::waited::after_25s_each;
use fastgate_status::Part;

const SIZES: [(u16, u16); 6] = [(80, 20), SMALL, (100, 30), FULL, WIDE, (200, 60)];

/// The row of the newest run.
fn newest(screen: &str) -> String {
    let found = screen.lines().find(|l| l.starts_with(" ▌"));
    // The detail of the widest window stands beside the list.
    let found = found.unwrap_or_else(|| panic!("no row\n{screen}"));
    found.chars().take(118).collect()
}

#[test]
fn a_wait_in_line_puts_no_mark_on_any_row() {
    for size in SIZES {
        let screen = screen(after_25s_each(25_000, 25_000), size, "");
        assert!(!screen.contains('▲'), "{screen}");
        assert!(newest(&screen).contains(" 50s "), "{screen}");
        says(&screen, &["usual 25s + 25s wait"]);
    }
}

#[test]
fn work_that_took_longer_is_marked_and_the_words_name_the_wait() {
    for size in SIZES {
        let screen = screen(after_25s_each(25_000, 50_000), size, "");
        assert!(newest(&screen).contains('▲'), "{screen}");
        says(&screen, &["▲ 25s more than the usual 25s + 25s wait"]);
    }
}

#[test]
fn a_run_whose_wait_is_not_known_has_no_mark_and_makes_no_usual_time() {
    let mut doc = after_25s_each(25_000, 50_000);
    let unknown = || Part::Unknown {
        why: "nobody kept it".into(),
    };
    commands(&mut doc).runs[0].parts = unknown();
    let one = screen(doc.clone(), FULL, "");
    assert!(!one.contains('▲'), "{one}");
    says(&one, &["usual 25s without a wait"]);
    // Two of the three before it are too few.
    commands(&mut doc).runs[1].parts = unknown();
    says(&screen(doc, FULL, ""), &["no usual time yet"]);
}
