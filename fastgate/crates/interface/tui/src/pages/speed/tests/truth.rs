//! What the page must name although it is small, and what it must not claim: a change of speed
//! from a change of what ran, a build that nobody told of, and a time of runs that were stopped.

use super::{FASTGATE, FULL, SMALL, changed, fastgate, line, page, selected};
use crate::testing::{Stage, busy, story};
use fastgate_status::{CaseTimes, Part, Spread, TargetDay};

#[test]
fn a_small_change_is_named_without_a_mark() {
    let doc = changed(|c| {
        c.targets.retain(|d| d.target == "unit");
        for d in &mut c.targets {
            let ms = if d.age > 6 { 1_800 } else { 2_300 };
            d.full.set_all(ms);
        }
    });
    // A small screen's row names it without its share, and the detail beside a list says both.
    let screen = page(doc.clone(), SMALL, ">lumen");
    let row = selected(&screen, "unit");
    assert!(row.contains("+0.5s") && !row.contains('▲'), "{row}");
    line(&screen, "✓ none");
    let screen = page(doc.clone(), (120, 40), ">lumen");
    let said = line(&screen, "Against   ");
    assert!(said.contains("+0.5s, 28%") && !said.contains('▲'), "{said}");
    let screen = page(doc.clone(), FULL, ">lumen");
    let row = selected(&screen, "unit");
    assert!(row.contains("+0.5s, 28%") && !row.contains('▲'), "{row}");
    line(&screen, "✓ none by 1s or more");
    line(
        &page(doc, FULL, ">lumen ?"),
        "named and gets no mark, because two runs",
    );
}

#[test]
fn a_small_change_sorts_between_the_marked_ones_and_the_steady_ones() {
    let doc = changed(|c| {
        for d in c.targets.iter_mut().filter(|d| d.target == "web") {
            d.full.set_all(if d.age < 7 { 12_800 } else { 12_000 });
        }
    });
    let screen = page(doc, FULL, ">harbor s s s");
    let at = |with: &str| {
        screen
            .find(with)
            .unwrap_or_else(|| panic!("{with}:\n{screen}"))
    };
    assert!(at("▲ 25s slower, ") < at("+0.8s, 7%"));
    assert!(at("+0.8s, 7%") < at("about the same  "));
}

#[test]
fn a_plain_command_is_not_said_to_build_nothing() {
    let none = changed(|c| {
        c.days.iter_mut().for_each(|d| d.parts.built_ms = 0);
        let plain = |d: &mut TargetDay| (d.build_ms, d.test_ms, d.phases_unknown) = (0, 0, 0);
        c.targets.iter_mut().for_each(plain);
    });
    for (size, words) in [(SMALL, "no build"), (FULL, "no build named")] {
        let screen = page(none.clone(), size, "");
        line(&screen, words);
        assert!(!screen.contains(" 0%"), "{screen}");
        assert!(!screen.contains('╌'), "its time is known:\n{screen}");
    }
}

#[test]
fn a_command_that_never_passed_is_not_said_to_have_tested() {
    let doc = changed(|c| {
        c.targets.retain(|d| d.target == "unit");
        for d in &mut c.targets {
            (d.build_ms, d.test_ms, d.phases_unknown) = (0, 0, 0);
            d.full = Spread::default();
        }
    });
    for size in [SMALL, FULL] {
        let screen = page(doc.clone(), size, ">lumen");
        let row = selected(&screen, "unit");
        assert!(row.contains("unknown") && !row.contains('█'), "{row}");
    }
}

#[test]
fn a_target_that_takes_many_times_as_long_has_no_share() {
    let doc = fastgate(|d| {
        let ms = if d.age > 6 { 1_000 } else { 67_000 };
        d.full.set_all(ms);
    });
    let screen = page(doc, FULL, "");
    line(&screen, "▲ 1m 06s slower  ");
    assert!(!screen.contains("6600%"), "{screen}");
}

#[test]
fn the_usual_run_has_no_mark_and_tells_too_few_from_none() {
    // The words under the value of the first tile.
    let tile = |doc, range: &str| {
        let screen = page(doc, FULL, range);
        let lines: Vec<&str> = screen.lines().collect();
        let at = lines.iter().position(|l| l.contains("╭ Usual run"));
        let head = lines[at.expect("the tile of the usual run")];
        let column = head[..head.find("╭ Usual run").unwrap_or(0)]
            .chars()
            .count();
        let below = lines[at.unwrap_or(0) + 2].chars().skip(column + 1);
        below
            .take_while(|c| *c != '│')
            .collect::<String>()
            .trim()
            .to_owned()
    };
    assert_eq!(tile(story(), ""), "was 1m 50s before");
    // Yesterday was counted whole, and nothing passed on it.
    let idle = changed(|c| c.days.retain(|d| d.age != 1));
    assert_eq!(tile(idle, "t t"), "none the day before");
    // fastgate began to count inside the 30 days, so their time before is not known.
    assert_eq!(tile(story(), "t"), "not counted before");
    let two = changed(|c| {
        let mut left = 2;
        for d in c
            .days
            .iter_mut()
            .filter(|d| d.age > 6 && d.project == FASTGATE)
        {
            d.whole.truncate(left);
            left -= d.whole.count();
        }
    });
    assert_eq!(tile(two.clone(), ""), "too few counted");
    let mut older = two;
    if let Part::Read(c) = &mut older.commands {
        c.oldest_ms = c.oldest_ms.map(|ms| ms - 3 * 86_400_000);
    }
    assert_eq!(tile(older, ""), "too few before");
}

#[test]
fn a_target_without_a_counted_time_before_is_not_said_to_have_had_no_runs() {
    let screen = page(story(), FULL, "t");
    assert!(selected(&screen, "fastgate").contains("  not counted  "));
    assert!(!screen.contains("no runs before"), "{screen}");
    line(
        &page(story(), FULL, "t ?"),
        "No run of it was counted the 30 days before.",
    );
    let older = changed(|c| c.oldest_ms = c.oldest_ms.map(|ms| ms - 90 * 86_400_000));
    line(&page(older, FULL, "t"), "no runs before");
}

#[test]
fn threads_are_unknown_with_a_reason_when_both_sums_miss_a_run() {
    let doc = changed(|c| {
        let day = c.days.iter_mut().find(|d| d.project == FASTGATE);
        day.expect("a day of fastgate").parts_unknown += 1;
        let target = c.targets.iter_mut().find(|d| d.project == FASTGATE);
        target.expect("a target of fastgate").cpu_unknown += 1;
    });
    let screen = page(doc, FULL, "");
    let tiles = line(&screen, "% building");
    assert!(tiles.contains("│ unknown  "), "{tiles}");
    line(&screen, "│ 1 run not measured  ");
}

#[test]
fn one_slow_run_of_a_test_is_marked_only_when_it_stands_out() {
    let slower = |by: u64| {
        let mut doc = story();
        if let Part::Read(timings) = &mut doc.timings
            && let Part::Read(cases) = &mut timings.cases
        {
            let case = cases.slowest.iter_mut().find(|c| c.target == "fastgate");
            case.expect("a test of fastgate").last_ms += by;
        }
        page(doc, FULL, "")
    };
    line(&slower(8_000), "▲ 8s");
    let little = slower(2_000);
    assert!(
        line(&little, "a_full_machine_waits").contains("+2s"),
        "{little}"
    );
    assert!(!line(&little, "a_full_machine_waits").contains('▲'));
}

#[test]
fn tests_that_could_not_be_read_are_unknown() {
    let mut doc = story();
    if let Part::Read(timings) = &mut doc.timings {
        timings.cases = Part::Unknown {
            why: "the store is locked".into(),
        };
    }
    line(&page(doc, FULL, ""), "unknown: the store is locked");
}

#[test]
fn hundreds_of_targets_with_their_own_tests_are_drawn() {
    let mut doc = busy();
    let Part::Read(c) = &doc.commands else {
        panic!("the busy document has its commands");
    };
    let mut names: Vec<(String, String)> = c
        .targets
        .iter()
        .filter(|d| d.kind == "test")
        .map(|d| (d.project.clone(), d.target.clone()))
        .collect();
    names.sort();
    names.dedup();
    assert!(names.len() > 400, "{}", names.len());
    let case = |(project, target): &(String, String), n: u64| CaseTimes {
        project: project.clone(),
        target: target.clone(),
        case_id: format!("{target}::case_{n}"),
        runs: 5,
        last_ms: 9_000 - n,
        previous_ms: None,
        p50_ms: 9_000 - n,
        p95_ms: 9_500,
        last_status: "passed".into(),
    };
    if let Part::Read(timings) = &mut doc.timings
        && let Part::Read(cases) = &mut timings.cases
    {
        let all = names
            .iter()
            .flat_map(|name| (0..7).map(move |n| case(name, n)));
        cases.slowest = all.collect();
    }
    let mut stage = Stage::new(doc);
    // A short box under the list keeps the target's facts; the slowest tests wait for room.
    for (width, height) in [FULL, (200, 60)] {
        stage.screen(width, height);
        stage.press("5 home enter");
        assert!(stage.screen(width, height).contains("case_0"));
        stage.press("end up up home esc");
        stage.screen(width, height);
    }
}

#[test]
fn a_saving_that_misses_some_is_told_in_minutes_below_one_hour() {
    let saved = |ms: u64| {
        let mut left = ms;
        let doc = fastgate(|d| (d.saved_ms, d.saved_unknown) = (std::mem::take(&mut left), 1));
        let screen = page(doc, FULL, "");
        selected(&screen, "fastgate").trim_end().to_owned()
    };
    let cell = |ms| saved(ms).rsplit(' ').next().unwrap_or_default().to_owned();
    assert_eq!(cell(633_600), "10m+", "never 0h+");
    assert_eq!(cell(59 * 60_000 + 59_000), "59m+");
    assert_eq!(cell(36_500_000), "10h+");
}

#[test]
fn the_time_of_reused_passes_is_not_called_a_shorter_run() {
    for (size, title) in [(SMALL, "╭ Not repeated"), (FULL, "╭ Tests not repeated")] {
        let screen = page(story(), size, "");
        line(&screen, title);
        line(&screen, "44 passes");
        assert!(!screen.to_lowercase().contains("by reuse"), "{screen}");
    }
    let why = super::super::explain::WORDS.iter();
    let why = why.copied().find(|w| w.0 == "Tests not repeated");
    assert!(why.is_some_and(|w| w.1.contains("several checks gets shorter by less")));
}
