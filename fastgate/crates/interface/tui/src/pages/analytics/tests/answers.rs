//! Every number is the answer's own, and a tab says when it has none.

use super::{OPEN, line, on, shown};
use crate::analysis::{Analyzed, Answer, Ask, Says};
use crate::app::Effect;
use crate::fmt;
use crate::testing::{Stage, analyses, story};
use fastgate_analyze::{Side, Time};

fn asked(stage: &Stage) -> Vec<String> {
    let asks = stage.did.iter().filter_map(|effect| match effect {
        Effect::Analyse(Ask::Analyze(words)) => Some(words.join(" ")),
        _ => None,
    });
    asks.collect()
}

fn told(words: &str) -> Box<Analyzed> {
    let words = words.split(' ').map(str::to_owned).collect();
    match analyses::Runs::default().answer(&Ask::Analyze(words)) {
        Ok(Answer::Analyzed(analyzed)) => analyzed,
        _ => panic!("the example answers"),
    }
}

fn took(time: &Time) -> String {
    let known = time.total().expect("a known time");
    fmt::took(u64::try_from(known.as_millis()).expect("milliseconds"))
}

fn middle(side: &Side) -> String {
    fmt::took(side.middle.expect("a known time").round() as u64)
}

#[test]
fn each_tab_asks_with_the_words_of_its_own_command() {
    let stage = on("tab tab tab tab");
    let days = "--since 7d --all-projects";
    let words = ["compare", "machine", "reuse", "failures"].map(|word| format!("{word} {days}"));
    let mut all = vec![days.to_owned()];
    all.extend(words);
    let mut asks = asked(&stage);
    asks.dedup();
    assert_eq!(asks, all);
    // A tab that was seen is there at once.
    let mut stage = on("tab V");
    let before = stage.did.len();
    stage.press("v");
    let again = stage.did[before..].iter();
    assert!(!again.clone().any(|e| matches!(e, Effect::Analyse(_))));
}

#[test]
fn the_summary_shows_the_numbers_of_its_answer() {
    let screen = shown(&mut on(""));
    let Says::Summary { summary, worth, .. } = told("--since 7d").says else {
        panic!("a summary");
    };
    let numbers = [
        took(&summary.cost.wall),
        took(&summary.cost.core),
        took(&summary.stages[0].time),
    ];
    line(&screen, &numbers.each_ref().map(String::as_str));
    for stage in &summary.stages {
        line(&screen, &[&took(&stage.time), "───"]);
    }
    for (finding, _) in &worth.first {
        line(&screen, &[&finding.title, &fmt::took(finding.time_ms)]);
    }
    for of in &summary.targets {
        let project = of.project.rsplit_once('-').expect("an ID").0;
        line(
            &screen,
            &[&of.target, project, &took(&of.core), &took(&of.time)],
        );
    }
}

#[test]
fn the_other_tabs_show_the_numbers_of_theirs() {
    let screen = shown(&mut on("tab"));
    let Says::Compare { found, .. } = told("compare --since 7d").says else {
        panic!("a comparison");
    };
    assert!(found.targets.time.less + found.targets.time.more > 0);
    for pair in &found.targets.pairs {
        let time = &pair.changes.time_ms;
        let (before, after) = (middle(&time.before), middle(&time.after));
        line(&screen, &[&pair.what.target, &before, &after, &time.said()]);
    }
    // Less time is faster, and the other two numbers have no such word.
    let (time, core) = (&found.targets.time, &found.targets.core);
    let faster = format!("{} faster, {} slower", time.less, time.more);
    let less = format!("{} less, {} more", core.less, core.more);
    line(&screen, &[&faster, &less]);
    let faster = format!("{} faster  {} slower", time.less, time.more);
    line(&screen, &["Targets, time ", &faster]);
    // The words stand there on a small screen too, and give way only to a longer row.
    let small = on("tab").screen(120, 40);
    line(&small, &["56 runs", "1 faster, 0 slower", "1 less, 0 more"]);
    // The red runs of each side are in no pair, and the page says how many.
    let red = [
        found.targets.before.not_green,
        found.targets.after.not_green,
    ];
    assert!(red[0] > 0 && red[1] > 0);
    let says = format!("left out: {} before, {} after", red[0], red[1]);
    line(&screen, &["Not green", &says]);
    let mut small = on("tab");
    small.styled(120, 40);
    small.press("?");
    line(&small.screen(120, 40), &["Not green", &says]);
    let screen = shown(&mut on("tab tab"));
    let Says::Machine { machine, .. } = told("machine --since 7d").says else {
        panic!("the machine");
    };
    for wait in &machine.waits {
        let longest = fmt::took(wait.longest_ms);
        line(&screen, &["for ", &longest, &took(&wait.time)]);
    }
    let screen = shown(&mut on("tab tab tab"));
    let Says::Reuse { reuse, .. } = told("reuse --since 7d").says else {
        panic!("the reuse");
    };
    line(&screen, &["an earlier pass", &took(&reuse.saved)]);
    for reason in &reuse.reasons {
        line(&screen, &[&took(&reason.ran.time), &took(&reason.ran.core)]);
    }
    let screen = shown(&mut on("tab tab tab tab"));
    let Says::Failures { failures, .. } = told("failures --since 7d").says else {
        panic!("the failures");
    };
    assert!(!failures.causes.is_empty() && !failures.both_ways.is_empty());
    for met in &failures.causes {
        line(
            &screen,
            &[&met.cause[0][..12], &met.target, &took(&met.time)],
        );
    }
}

#[test]
fn it_opens_at_once_and_says_what_is_being_read() {
    for tabs in 0..5 {
        let mut stage = Stage::new(story());
        stage.slow_analysis = true;
        stage.styled(190, 60);
        stage.press(OPEN);
        (0..tabs).for_each(|_| stage.press("tab"));
        let screen = shown(&mut stage);
        assert!(screen.contains("The runs are being read"), "{screen}");
        // The key numbers keep their places, so the page does not jump.
        let names = |screen: &str| {
            let titles = screen.lines().nth(4).expect("the numbers' titles");
            let words = titles.split(['╭', '╮', '─', '│']).map(str::trim);
            let words = words.filter(|word| !word.is_empty() && !word.contains("Errors"));
            words.map(str::to_owned).collect::<Vec<_>>()
        };
        let before = names(&screen);
        assert_eq!(screen.matches("reading…").count(), 5, "{screen}");
        stage.answer_analysis();
        let screen = shown(&mut stage);
        assert!(!screen.contains("being read"), "{screen}");
        assert_eq!(names(&screen), before);
    }
}

#[test]
fn an_answer_that_is_made_again_leaves_the_old_one_in_view() {
    let mut stage = on("");
    stage.slow_analysis = true;
    stage.press("r");
    let screen = shown(&mut stage);
    assert!(screen.contains("set the end of"), "{screen}");
    assert!(screen.contains("reading newer runs"), "{screen}");
    stage.answer_analysis();
    assert!(!shown(&mut stage).contains("reading newer runs"));
}

#[test]
fn what_no_run_says_of_its_time_stands_there_once() {
    for (wide, high) in [(190, 60), (120, 40)] {
        let mut stage = Stage::new(story());
        stage.analyses.untold = true;
        stage.styled(wide, high);
        stage.press(OPEN);
        let screen = stage.screen(wide, high);
        let inside = |l: &&str| !l.contains("What to change first");
        let bars = screen
            .lines()
            .skip_while(|l| !l.contains("Where the time went"));
        let bars: Vec<&str> = bars.take_while(inside).collect();
        let says = |word: &str| bars.iter().filter(|l| l.contains(word)).count();
        assert_eq!((says("unknown"), says("not recorded")), (0, 1), "{screen}");
        assert!(line(&screen, &["tested ", "%"]).contains("m "), "{screen}");
    }
}

#[test]
fn a_page_has_one_number_for_the_core_time_that_nobody_measured() {
    let mut stage = Stage::new(story());
    stage.analyses.unmeasured = true;
    stage.styled(190, 60);
    stage.press(OPEN);
    let screen = shown(&mut stage);
    let number = |says: &str, after: &str| {
        let line = line(&screen, &[says, after]);
        let before = line.split(after).next().unwrap_or_default();
        before.split_whitespace().next_back().map(str::to_owned)
    };
    let below = number("No core time", " targets").expect("a number");
    let of_the_sum = number("unknown", " targets unknown").expect("a number");
    assert_eq!(of_the_sum, below, "{screen}");
    let runs = stage.analyses.example().read().lacking.core;
    assert_ne!(below, runs.to_string(), "it counts targets, not runs");
}

#[test]
fn a_store_that_cannot_be_read_says_why() {
    let mut stage = Stage::new(story());
    stage.analyses.broken = Some("the store is locked");
    stage.press(OPEN);
    let screen = shown(&mut stage);
    assert!(screen.contains("the store is locked"), "{screen}");
    assert_eq!(screen.matches("unknown").count(), 5, "{screen}");
}

#[test]
fn days_without_a_run_say_so_on_every_tab_and_show_no_zero() {
    for tabs in 0..5 {
        let mut stage = Stage::new(story());
        stage.analyses.none = true;
        stage.styled(190, 60);
        stage.press(OPEN);
        (0..tabs).for_each(|_| stage.press("tab"));
        let screen = shown(&mut stage);
        assert!(screen.contains("No run is kept for these days"), "{screen}");
        assert!(!screen.contains("0ms"), "{screen}");
    }
}
