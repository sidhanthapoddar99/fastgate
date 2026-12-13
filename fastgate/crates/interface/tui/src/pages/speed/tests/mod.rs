mod truth;

use crate::testing::{Stage, blank, committed, fresh, story};
use fastgate_status::{Commands, Part, Status, TargetDay};

const SMALL: (u16, u16) = (80, 24);
const FULL: (u16, u16) = (120, 40);
const WIDE: (u16, u16) = (160, 48);

/// The story with its kept commands changed.
fn changed(change: impl FnOnce(&mut Commands)) -> Status {
    let mut doc = story();
    match &mut doc.commands {
        Some(Part::Read(c)) => change(c),
        _ => panic!("the story has its commands"),
    }
    doc
}

/// The story with every day of one of fastgate's own targets changed.
fn fastgate(mut change: impl FnMut(&mut TargetDay)) -> Status {
    changed(|c| {
        let days = c.targets.iter_mut();
        days.filter(|d| d.kind == "test" && d.target == "fastgate")
            .for_each(&mut change);
    })
}

/// The page of a document, after these keys.
fn page(doc: Status, (width, height): (u16, u16), keys: &str) -> String {
    let mut stage = Stage::new(doc);
    stage.screen(width, height);
    stage.press("4");
    stage.press(keys);
    stage.screen(width, height)
}

fn line<'a>(screen: &'a str, with: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(with));
    found.unwrap_or_else(|| panic!("no line has {with:?}:\n{screen}"))
}

/// The first row of the list: the selected one.
fn first(screen: &str) -> &str {
    line(screen, "▌ fastgate ")
}

/// How many cells of Friday's bar are built, tested and neither.
fn bar(doc: &Status) -> [usize; 3] {
    let screen = page(doc.clone(), FULL, "");
    let friday = line(&screen, "   Fri  ");
    ['▓', '█', '─'].map(|c| friday.matches(c).count())
}

#[test]
fn the_page_at_each_size() {
    let size = |size: (u16, u16)| format!("{} by {}", size.0, size.1);
    let of = |at| (size(at), page(story(), at, ""));
    let sizes = [SMALL, FULL, WIDE, (200, 60)];
    let mut screens: Vec<(String, String)> = sizes.map(of).into();
    for (name, doc, at, keys) in [
        ("30 days", story(), FULL, "t"),
        ("a check", story(), FULL, "end"),
        ("nothing could be read", blank(), SMALL, ""),
        ("a new machine", fresh(), SMALL, ""),
    ] {
        screens.push((format!("{name}, {}", size(at)), page(doc, at, keys)));
    }
    committed("speed", &screens);
}

#[test]
fn stopped_runs_change_no_split_of_a_target() {
    let doc = fastgate(|d| {
        if d.age == 1 {
            d.phases_wall_ms = Some(d.wall_ms);
            (d.runs, d.phases_unknown) = (d.runs + 2, 2);
            d.wall_ms += 600_000;
        }
    });
    assert_eq!(bar(&doc), bar(&story()));
    let row = |doc: &Status| {
        first(&page(doc.clone(), FULL, ""))
            .split("     6")
            .next()
            .map(str::to_owned)
    };
    assert_eq!(row(&doc), row(&story()));
    let help = page(doc, FULL, "?");
    line(&help, "4 of its 67 runs did not say how their time split.");
    line(&help, "The bar is the split of the others.");
}

#[test]
fn time_that_nobody_split_is_unknown() {
    let doc = fastgate(|d| {
        (d.build_ms, d.test_ms, d.phases_unknown) = (0, 0, d.runs);
    });
    let screen = page(doc, FULL, "");
    assert!(first(&screen).contains("unknown"), "{screen}");
    assert!(line(&screen, "   Fri  ").contains("╌╌"), "{screen}");
}

#[test]
fn a_target_that_mostly_waits_is_not_said_to_only_test() {
    let tests = |tenths: u64| {
        bar(&fastgate(|d| {
            (d.build_ms, d.test_ms) = (0, d.wall_ms * tenths / 10);
        }))
    };
    let [_, tested, neither] = tests(3);
    assert!(neither > 2 * tested && tested > 0);
    assert_eq!(tests(10)[2], 0);
}

#[test]
fn threads_are_a_floor_or_unknown_when_runs_were_not_measured() {
    let some = fastgate(|d| {
        d.cpu_wall_ms = None;
        d.cpu_unknown = 1;
    });
    let screen = page(some.clone(), WIDE, "");
    line(&screen, "keeps at least 14.2 of 32 threads busy");
    assert!(first(&screen).contains("14.2+"), "{screen}");
    line(
        &page(some, WIDE, "?"),
        "The processor time of 14 of its 63 runs was not measured.",
    );
    // Nothing measured is not a floor of 0.
    let none = fastgate(|d| {
        (d.cpu_ms, d.cpu_wall_ms, d.cpu_unknown) = (0, None, d.runs);
    });
    let screen = page(none, WIDE, "");
    assert!(first(&screen).contains("unknown"), "{screen}");
    assert!(!screen.contains("keeps "), "{screen}");
}

#[test]
fn sums_that_miss_runs_are_floors() {
    let doc = fastgate(|d| (d.saved_unknown, d.write_unknown) = (1, 1));
    let screen = page(doc.clone(), WIDE, "");
    let row = first(&screen);
    assert!(row.contains("2h 05m+") || row.contains("2h+"), "{row}");
    assert!(row.trim_end().ends_with('+'), "{row}");
    line(&screen, "at least 6h 40m");
    let help = page(doc, WIDE, "?");
    line(&help, "is no longer kept.");
    line(&help, "wrote was not measured.");
}

#[test]
fn each_range_names_what_it_compares_with() {
    for (keys, head) in [
        ("", "Against the week before"),
        ("t", "Against 30 days before"),
        ("t t", "Against the day before"),
    ] {
        line(&page(story(), FULL, keys), head);
    }
    let month = page(story(), FULL, "t");
    line(&month, "Each week");
    line(&month, "—  before fastgate counted");
    assert!(line(&month, " rust ").contains("not counted"));
    assert!(
        !month.contains("did not run"),
        "it was not counted:\n{month}"
    );
    line(&page(story(), FULL, "t ?"), "fastgate counts since 29 Nov.");
}

#[test]
fn too_few_runs_have_no_usual_time_and_say_how_many_there_are() {
    let doc = fastgate(|d| match d.age {
        0 => d.full_ms.truncate(1),
        _ => d.full_ms.clear(),
    });
    let screen = page(doc, FULL, "/ fastgate enter");
    let row = line(&screen, "fastgate   fastgate");
    assert!(
        row.contains("2 runs") && row.contains("too few runs"),
        "{row}"
    );
    let today = page(story(), FULL, "t t down down down down down down down ?");
    line(&today, "Every pass today was reused, so it did not run.");
}

#[test]
fn enter_shows_the_runs_of_the_selected_target() {
    let screen = page(story(), FULL, "down enter");
    line(&screen, "[2 Runs]");
}

#[test]
fn it_sorts_by_what_got_slower_most() {
    let keys = "s s s s";
    let screen = page(story(), FULL, keys);
    let rows: Vec<&str> = screen.lines().filter(|l| l.contains("slower, ")).collect();
    assert!(
        rows[0].contains("41s") && rows[1].contains("25s"),
        "{screen}"
    );
    let at = |with: &str| screen.find(with).unwrap_or(usize::MAX);
    assert!(at("25s slower, ") < at("about the same"));
    assert!(at("about the same") < at("7s faster, "), "{screen}");
}

#[test]
fn an_empty_page_says_why() {
    let screen = page(fresh(), FULL, "");
    line(
        &screen,
        "No target has run 3 times yet, so there is no usual time",
    );
    assert!(!screen.contains('✓'), "nothing was compared:\n{screen}");
    let some = changed(|c| c.targets.retain(|d| (7..13).contains(&d.age)));
    line(&page(some, FULL, ""), "No target ran in the last 7 days.");
}

#[test]
fn a_check_has_no_tests_to_list() {
    let screen = page(story(), FULL, "end c");
    line(&screen, "A check has no tests to list.");
    assert!(!screen.contains("Slowest tests"), "{screen}");
}
