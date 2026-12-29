use crate::app::Effect;
use crate::model::runs::outcome;
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::outcome::{FAILED, INTERRUPTED, NOT_RUN, PASSED};
use fastgate_status::{Activity, Part, Shared, Status};

fn with(activity: Part<Activity>) -> Status {
    let mut doc = story();
    doc.activity = activity.map(Shared::from);
    doc
}

#[test]
fn the_tabs_the_measure_and_the_colours_turn_with_their_keys() {
    let mut s = Stage::new(story());
    s.press("7 >*");
    let screen = s.screen(120, 36);
    assert!(screen.contains("What stands out"), "{screen}");
    assert!(screen.contains("Who runs tests"), "{screen}");
    s.press("v");
    assert!(s.screen(120, 36).contains("Runs a day, by who started it"));
    s.press("m b");
    assert!(s.screen(120, 36).contains("Tests run a day, by project"));
    s.press("v");
    assert!(s.screen(120, 36).contains("The machine, each day"));
    s.press("V V");
    assert!(s.screen(120, 36).contains("What stands out"));
}

#[test]
fn every_tab_fits_each_size_and_theme() {
    for keys in [
        "7",
        "7 >*",
        "7 >* v",
        "7 >* v v",
        "7 >* v v v",
        "7 >* v v v v",
        "7 >* v t t t",
        "7 >* v v v v t t t",
    ] {
        crate::testing::fits(&story(), keys);
    }
}

#[test]
fn days_without_numbers_are_missing_and_never_zero() {
    let mut s = Stage::new(story());
    // The story keeps runs from 13 days ago; 30 days reach further back.
    s.press("7 >* v t t");
    let screen = s.screen(160, 48);
    let old = screen
        .lines()
        .find(|l| l.contains("Sat 28 Nov"))
        .expect("a day before the store's oldest");
    assert!(old.contains('·') && !old.contains(" 0 "), "{old}");
    s.press("G");
    assert!(s.screen(160, 48).contains("no numbers this far back"));
}

#[test]
fn a_count_no_run_kept_is_unknown() {
    let mut doc = story();
    if let Part::Read(a) = &mut doc.activity {
        let a: &mut Activity = a;
        for b in a
            .days
            .iter_mut()
            .chain(a.hours.iter_mut())
            .filter(|b| b.age == 0)
        {
            b.tests_unknown = b.runs;
        }
    }
    let mut s = Stage::new(doc);
    s.press("7 >* v");
    let screen = s.screen(160, 48);
    // Today's row is selected, and its detail has the count.
    let said = screen.lines().any(|l| l.contains("Tests run   unknown"));
    assert!(said, "{screen}");
    assert!(
        screen.contains("Tests run") && !screen.contains("Tests run   0"),
        "{screen}"
    );
}

/// The story with one bucket of runs of today: how many passed, failed, could not run and were
/// stopped.
fn ended([passed, failed, not_run, interrupted]: [u64; 4]) -> Status {
    let mut doc = first_day();
    if let Part::Read(a) = &mut doc.activity {
        a.days.truncate(1);
        let b = &mut a.days[0];
        b.runs = passed + failed + not_run + interrupted;
        (b.passed, b.failed) = (passed, failed);
        (b.not_run, b.interrupted) = (not_run, interrupted);
    }
    doc
}

#[test]
fn a_result_has_the_sign_and_the_colour_that_the_runs_page_gives_it() {
    let theme = Theme::exact(Scheme::Violet);
    for (at, result) in [PASSED, FAILED, NOT_RUN, INTERRUPTED].iter().enumerate() {
        let (sign, word, role) = outcome(result);
        let mut counts = [0; 4];
        counts[at] = 8;
        let mut s = Stage::new(ended(counts)).theme(theme);
        s.press("7 >* v b b");
        let screen = s.screen(160, 48);
        let key = screen.lines().find(|l| l.contains("Runs a day, by result"));
        let named = key.is_some_and(|l| l.contains(&format!("{sign} {word}")));
        assert!(named, "the key names {word}:\n{screen}");
        assert!(
            screen.contains(&format!("8: {sign} 8")),
            "{word}:\n{screen}"
        );
        let buffer = s.styled(160, 48);
        let bar = buffer.content.iter().filter(|c| c.symbol() == "█");
        let colours: Vec<_> = bar.map(|c| Some(c.fg)).collect();
        assert!(!colours.is_empty(), "{word} has a bar:\n{screen}");
        let own = theme.style(role).fg;
        assert!(colours.iter().all(|c| *c == own), "{word}: {colours:?}");
    }
}

#[test]
fn the_smallest_window_has_room_for_the_name_of_every_result() {
    let mut s = Stage::new(ended([4, 1, 2, 1]));
    s.press("7 >* v b b");
    let screen = s.screen(80, 24);
    let key = "✓ passed ✗ failed – stopped ! not run";
    assert!(screen.contains(key), "{screen}");
}

#[test]
fn c_copies_the_command_that_prints_the_days_shown() {
    let mut s = Stage::new(story());
    s.press("7 >* t c");
    let sent: Vec<&str> = s
        .did
        .iter()
        .filter_map(|e| match e {
            Effect::Copy(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["fastgate status --machine --json --activity 30"]);
}

#[test]
fn a_sum_not_read_says_why_and_an_empty_store_says_how_to_fill_it() {
    let reading = Part::None {
        why: fastgate_status::ACTIVITY_NOT_ASKED.into(),
    };
    let mut s = Stage::new(with(reading));
    s.press("7 >*");
    assert!(s.screen(120, 36).contains("The sums are being read."));
    let empty = Activity {
        keep_days: 90,
        ..Activity::default()
    };
    let mut s = Stage::new(with(Part::Read(empty)));
    s.press("7 >*");
    let screen = s.screen(120, 36);
    assert!(screen.contains("No run is kept yet."), "{screen}");
    assert!(
        !screen.contains(" 0 "),
        "an empty store shows no zeros: {screen}"
    );
}

/// The story with runs of today only, as on the first day of a store.
fn first_day() -> Status {
    let mut doc = story();
    if let Part::Read(a) = &mut doc.activity {
        a.hours.retain(|b| b.age == 0);
        a.days.retain(|b| b.age == 0);
        a.oldest_ms = Some(doc.at_ms.cast_signed() - 3_600_000);
    }
    doc
}

#[test]
fn the_screens_are_as_committed() {
    let mut screens = Vec::new();
    let mut shoot = |name: &str, doc: &Status, keys: &str, (w, h): (u16, u16)| {
        let mut s = Stage::new(doc.clone());
        s.press(keys);
        screens.push((format!("{name}, {w} by {h}"), s.screen(w, h)));
    };
    let tabs = [
        ("summary", "7 >*"),
        ("runs", "7 >* v"),
        ("machine", "7 >* v v"),
        ("agents", "7 >* v v v"),
    ];
    for (name, keys) in tabs {
        for size in [(80, 24), (120, 40), (160, 48)] {
            shoot(name, &story(), keys, size);
        }
    }
    shoot(
        "calendar over 30 days",
        &story(),
        "7 >* v v v v t t",
        (120, 40),
    );
    shoot("the first day", &first_day(), "7 >* v", (120, 40));
    shoot("the first day, summary", &first_day(), "7 >*", (80, 24));
    shoot("nothing read", &crate::testing::blank(), "7 >*", (80, 24));
    shoot(
        "nothing kept yet",
        &crate::testing::fresh(),
        "7 >* v",
        (120, 40),
    );
    crate::testing::committed("activity", &screens);
}
