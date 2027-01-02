//! What was written in all, where it went, and what caching kept off the SSD.

use super::honest::commands;
use super::{WIDE, at, cells, line};
use crate::fmt;
use crate::testing::{blank, fits, sample, story};
use fastgate_base::written::Written;
use fastgate_status::Status;

/// What the checks of the project wrote on one day, as the view words it.
fn on(doc: &Status, project: &str, age: u32) -> fastgate_base::written::Shown {
    let mut doc = doc.clone();
    let days = commands(&mut doc).targets.iter();
    let days = days.filter(|day| day.age == age && day.project.starts_with(project));
    let mut all = Written::default();
    days.for_each(|day| all.add(&day.written()));
    all.shown(fmt::disk)
}

/// The box "Written and saved", from its top edge to its lower one.
fn saved(screen: &str) -> String {
    let lines = screen.lines();
    let lines = lines.skip_while(|l| !l.contains("╭ Written and saved "));
    let lines: Vec<&str> = lines.take_while(|l| !l.contains('╰')).collect();
    assert!(!lines.is_empty(), "no such box in\n{screen}");
    lines.join("\n")
}

/// One check of the week has no number for the SSD and one none for RAM, so both are least
/// amounts, and the share is about so much.
#[test]
fn the_page_has_the_numbers_of_the_json_document() {
    let mut doc = sample();
    let screen = at(&doc, "6", WIDE);
    let sums = commands(&mut doc).written.iter();
    let mut sums = sums.filter(|sum| sum.project.is_some() && sum.from_age == 6);
    let told = &sums.next().expect("the sums of the project").told;
    let size = |bytes: Option<u64>| fmt::disk(bytes.expect("a number"));
    let share = told.cached.expect("a share") * 100.0;
    let [written, ssd, ram, reused, cached] = [
        format!("{}+", size(told.written_bytes)),
        format!("{}+", size(told.ssd_bytes)),
        format!("{}+", size(told.ram_bytes)),
        format!("~{}", size(told.reused_bytes)),
        format!("~{share:.0}%"),
    ];
    let row = cells(&screen, "harbor");
    // The cell between is what went to the SSD today.
    assert_eq!(row[0], written, "{screen}");
    assert_eq!(row[2..6], [&*ssd, &*ram, &*reused, &*cached], "{screen}");
    let all = line(&screen, "│ 2 days ");
    for text in [written, ssd, ram, reused, cached] {
        assert!(all.contains(&text), "{text}: {all}");
    }
}

#[test]
fn an_open_project_says_each_day_and_why_its_builds_kept_out_of_ram() {
    let doc = story();
    let screen = at(&doc, "6 >fastgate", (160, 48));
    let said = saved(&screen);
    for (age, name) in [(0, "Today"), (1, "Fri"), (6, "Sun")] {
        let day = line(&said, &format!("│ {name} "));
        let own = on(&doc, "fastgate", age);
        for text in [
            own.written,
            own.ssd,
            own.ram,
            own.reused,
            own.off_ssd,
            own.cached,
        ] {
            assert!(day.contains(&text), "{text}: {day}");
        }
    }
    let builds = "Rust builds in 7 days: 63 in RAM, 14 not: ram.budget is full (14)";
    assert!(said.contains(builds), "{said}");
    // Of every project together, the most frequent reason stands first.
    let all = at(&doc, "6", WIDE);
    let why = "49 not: the build folder is outside the checkout (35), ram.budget";
    assert!(saved(&all).contains(why), "{all}");
}

#[test]
fn a_day_that_lacks_one_check_says_at_least_and_one_that_lacks_all_is_unknown() {
    let mut doc = story();
    let friday = commands(&mut doc).targets.iter_mut();
    let mut friday = friday.filter(|d| d.age == 1 && d.project.starts_with("harbor"));
    let day = friday.next().expect("a check of Friday");
    (day.ram_bytes, day.ram_unknown) = (5_000_000_000, 1);
    let said = saved(&at(&doc, "6 >harbor", (160, 48)));
    assert!(line(&said, "│ Fri ").contains(" 5.0 GB+ "), "{said}");
    assert!(!line(&said, "│ Thu ").contains("5.0 GB+"), "{said}");
    // The runs of a fastgate that did not count them.
    let targets = commands(&mut doc).targets.iter_mut();
    targets.for_each(|d| (d.ram_bytes, d.ram_unknown) = (0, d.runs));
    let screen = at(&doc, "6", WIDE);
    assert_eq!(cells(&screen, "harbor")[3], "unknown", "{screen}");
    let today = saved(&screen);
    let today = line(&today, "│ Today ");
    assert!(today.contains(" unknown "), "{today}");
    assert!(!today.contains(" 0 GB "), "{today}");
}

#[test]
fn a_small_window_keeps_what_was_written_and_cached() {
    let heads = |screen: &str| line(screen, "WHO WROTE").to_owned();
    let small = heads(&at(&story(), "6", (80, 24)));
    for head in ["WRITTEN", "SSD", "RAM", "CACHED"] {
        assert!(small.contains(head), "{head}: {small}");
    }
    // Beside the details of an open project there is room for two of them.
    let beside = heads(&at(&story(), "6 >harbor", (120, 40)));
    assert!(beside.contains("SSD") && beside.contains("CACHED"));
    // A window of more lines has the box too, and the list keeps its rows.
    for size in [(80, 40), (120, 40)] {
        let screen = at(&story(), "6", size);
        let today = on(&story(), "", 0);
        let said = saved(&screen);
        let line = line(&said, "│ Today ");
        for text in [today.written, today.ssd, today.ram, today.cached] {
            assert!(line.contains(&text), "{text}: {line}");
        }
        assert!(screen.contains("● docs-site "), "{screen}");
        assert!(screen.contains("│ Saved "), "{screen}");
    }
    fits(&story(), "6 >harbor");
}

#[test]
fn without_a_run_there_is_no_box() {
    let screen = at(&blank(), "6", (120, 40));
    assert!(!screen.contains("Written and saved"), "{screen}");
}

#[test]
fn recipe_steps_are_separate_from_rust_and_unknown_writes_remain_unknown() {
    let mut doc = sample();
    let commands = commands(&mut doc);
    let project = commands.targets[0].project.clone();
    commands.recipe_cache.push(fastgate_status::RecipeDay {
        project: project.clone(),
        age: 0,
        in_ram: 2,
        on_disk: 1,
        ram_bytes: 0,
        unknown: 2,
    });
    commands.recipe_cache.push(fastgate_status::RecipeDay {
        project,
        age: 7,
        in_ram: 10,
        on_disk: 0,
        ram_bytes: 512,
        unknown: 0,
    });
    let screen = at(&doc, "6", WIDE);
    let words = saved(&screen);
    assert!(
        words.contains("Recipe steps in 7 days: 2 in RAM, 1 on disk"),
        "{words}"
    );
    assert!(words.contains("RAM writes unknown"), "{words}");
    assert!(words.contains("Rust builds in 7 days"), "{words}");
}
