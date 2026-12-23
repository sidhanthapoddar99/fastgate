//! Keys, gaps, and what is never said.

use super::{HARBOR, ROOMY, at, reusing, rows, said, stored};
use crate::pages::Page;
use crate::testing::{Stage, story};
use fastgate_status::Part;

#[test]
fn a_rank_stays_with_its_row_under_a_sort_and_a_find() {
    let screen = at(&story(), "7 / api enter", ROOMY);
    assert!(rows(&screen)[0].starts_with("2  "), "{screen}");
    let screen = at(&story(), "7 s s s", ROOMY);
    assert!(rows(&screen)[0].starts_with("3  "), "{screen}");
}

#[test]
fn enter_opens_the_target_on_speed_and_nothing_for_a_folder() {
    let mut s = Stage::new(story());
    s.press("7 down enter");
    assert_eq!(s.app().page, Page::Speed);
    let mut s = Stage::new(story());
    s.press("7 down down enter");
    assert_eq!(s.app().page, Page::Improve);
}

fn copied(keys: &str) -> String {
    let mut s = Stage::new(story());
    s.press(keys);
    format!("{:?}", s.did)
}

#[test]
fn a_command_is_copied_with_the_folder_it_must_run_in() {
    let harbor = copied("7 down c");
    assert!(harbor.contains("cd /home/dev/projects/harbor/"), "{harbor}");
    assert!(
        harbor.contains("&& fastgate times --slowest 20 -- api"),
        "{harbor}"
    );
    // The folder in view is already fastgate's.
    let here = copied("7 c");
    assert!(!here.contains("cd /home"), "{here}");
    let mut s = Stage::new(reusing());
    s.press("7 c");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("First add cache-inputs = \"declared\" under [target.fastgate]"),
        "{screen}"
    );
    let folder = copied("7 down down c");
    assert!(folder.contains("/home/dev/projects/harbor/.worktrees/slot-4"));
    assert!(
        !folder.contains("rm "),
        "a path, not a command that deletes it"
    );
}

#[test]
fn the_danger_stands_at_every_size() {
    for size in [(80, 24), (100, 30), (120, 40)] {
        let screen = at(&reusing(), "7", size);
        assert!(screen.contains("! Careful"), "{size:?}\n{screen}");
        let folder = said(&at(&story(), "7 down down", size));
        assert!(folder.contains("not the worktree"), "{size:?}\n{folder}");
    }
}

#[test]
fn projects_that_were_not_analysed_are_named() {
    let mut doc = story();
    stored(&mut doc).projects.retain(|p| p.project != HARBOR);
    let says = at(&doc, "7 ?", ROOMY);
    assert!(says.contains("Not analysed"), "{says}");
    assert!(says.contains("harbor"), "{says}");
}

#[test]
fn without_stored_suggestions_the_others_still_stand() {
    let mut doc = story();
    doc.insights = Some(Part::Unknown {
        why: "the store is locked".into(),
    });
    let screen = at(&doc, "7", ROOMY);
    assert!(screen.contains("41s slower"), "{screen}");
    assert!(screen.contains("the stored ones unread"), "{screen}");
    line(&screen, "│ 3+ ");
    let says = at(&doc, "7 ?", ROOMY);
    assert!(says.contains("the store is locked"), "{says}");
}

#[test]
fn beside_the_detail_the_list_keeps_the_change_and_its_status_and_the_detail_the_rest() {
    let screen = at(&reusing(), "7 down", (120, 40));
    line(&screen, "╭ Suggestions");
    let detail = said(&screen);
    let rows = rows(&screen);
    assert!(
        rows[1].starts_with("2 Find what made it 41s slower"),
        "{screen}"
    );
    // Beside the detail the row keeps what to change and its status.
    assert!(rows[1].ends_with("not started"), "{screen}");
    assert!(rows[3].starts_with("4 Delete builds unused"), "{screen}");
    assert!(rows[3].ends_with('—'), "{screen}");
    // The words that stood above the table, then the time and the disk a day, and how sure.
    let intro = "~ marks an estimate. Savings overlap, so they do not add up.";
    assert!(detail.contains(intro), "{screen}");
    assert!(
        line(&screen, "│ Saves").contains("~5m 16s a day"),
        "{screen}"
    );
    assert!(line(&screen, "Evidence").contains("strong"), "{screen}");
    line(&screen, "fastgate · fastgate");
}

fn line<'a>(screen: &'a str, with: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(with));
    found.unwrap_or_else(|| panic!("no line has {with:?}:\n{screen}"))
}

#[test]
fn the_detail_draws_the_targets_days_and_a_folder_has_none() {
    let mut s = Stage::new(story());
    s.press("7");
    let screen = s.screen(ROOMY.0, ROOMY.1);
    // The menu's row on this line has a dot of its own.
    let (_, days) = line(&screen, "│ Days ")
        .split_once("│ Days ")
        .expect("found");
    let strip: String = days.chars().filter(|c| "▁▂▃▄▅▆·".contains(*c)).collect();
    assert_eq!(strip.chars().count(), 30, "{days}");
    assert!(
        said(&screen).contains("The last 30 days, a cell each"),
        "{screen}"
    );
    let folder = rows(&screen).iter().position(|r| r.contains("Delete"));
    for _ in 0..folder.expect("a folder") {
        s.press("down");
    }
    let screen = s.screen(ROOMY.0, ROOMY.1);
    assert!(!screen.contains("│ Days "), "{screen}");
}

#[test]
fn each_day_of_a_target_takes_its_own_cell_the_oldest_first() {
    let mut doc = story();
    let c = super::commands(&mut doc);
    let own = |d: &&fastgate_status::TargetDay| d.project == super::FASTGATE && d.kind == "test";
    let ages: Vec<u32> = c
        .targets
        .iter()
        .filter(own)
        .filter(|d| d.full.count() > 0)
        .map(|d| d.age)
        .collect();
    let days: [Option<u64>; 30] =
        crate::model::speed::daily(c, (super::FASTGATE, "test", "fastgate"));
    for (at, day) in days.iter().enumerate() {
        let age = (29 - at) as u32;
        assert_eq!(day.is_some(), ages.contains(&age), "age {age}");
    }
}
