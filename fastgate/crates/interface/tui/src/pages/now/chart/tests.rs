use super::*;
use crate::testing::{Stage, story};

fn point(at_s: u64, busy: Option<f64>) -> Point {
    Point {
        at_ms: 1_797_066_000_000 + at_s * 1000,
        busy_threads: busy,
        memory_available: None,
        fastgate_cpu: None,
        fastgate_memory: None,
    }
}

fn averages(points: &[Point], cells: u16) -> Vec<Option<f64>> {
    Stretch::of(points, cells).averages(points, &|p| p.busy_threads)
}

#[test]
fn a_time_without_a_reading_is_a_gap_and_not_an_idle_machine() {
    let seconds = (0..40).chain(80..120);
    let points: Vec<Point> = seconds.map(|s| point(s, Some(8.0))).collect();
    let drawn = averages(&points, 41);
    assert!(drawn.iter().any(Option::is_none), "{drawn:?}");
    assert!(drawn.iter().flatten().all(|v| *v == 8.0), "{drawn:?}");
    let unread: Vec<Point> = (0..40).map(|s| point(s, (s > 20).then_some(1.0))).collect();
    assert_eq!(averages(&unread, 40).first(), Some(&None));
}

#[test]
fn a_view_that_just_opened_has_no_gaps_and_says_its_real_length() {
    let points: Vec<Point> = (0..9).map(|s| point(s, Some(3.0))).collect();
    let drawn = averages(&points, 40);
    assert!(
        drawn.len() < 8 && drawn.iter().all(Option::is_some),
        "{drawn:?}"
    );
    assert_eq!(length(8_000), "8 seconds");
    assert_eq!(length(119_400), "119 seconds");
    assert_eq!(length(599_000), "10 minutes");
}

#[test]
fn a_new_reading_changes_only_the_last_column() {
    let points = |to: u64| -> Vec<Point> {
        let busy = |s: u64| Some((s % 32) as f64);
        (to - 600..to).map(|s| point(s, busy(s))).collect()
    };
    let (one, two) = (averages(&points(1_003), 40), averages(&points(1_004), 40));
    let inside = 1..one.len() - 1;
    assert_eq!(one[inside.clone()], two[inside]);
}

/// The lines of the machine's box, from its top edge to its bottom one.
fn machine_box(screen: &str) -> Vec<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let top = lines.iter().position(|l| l.contains("█ fastgate"));
    let Some(top) = top else {
        return Vec::new();
    };
    let before = |l: &str| l.find('╭').map_or(0, |at| l[..at].chars().count());
    let at = before(lines[top]);
    let inside = |l: &str| l.chars().skip(at).collect::<String>();
    lines[top..]
        .iter()
        .map(|l| inside(l))
        .take_while(|l| !l.starts_with('╰'))
        .collect()
}

#[test]
fn both_charts_stand_in_one_box_where_the_rows_allow_it() {
    for height in [40, 30] {
        let screen = Stage::new(story()).screen(120, height);
        let chart = machine_box(&screen);
        assert!(chart[0].contains("Machine, "), "{screen}");
        let named = |name: &str| chart.iter().any(|l| l.contains(&format!("│ {name} ")));
        assert!(named("Processor") && named("Memory"), "{screen}");
        // With two rows to an area, the second says the value now.
        let now = chart.iter().any(|l| l.contains("72% now"));
        assert!(now || height < 40, "{screen}");
        // The finished runs keep rows of their own above it.
        assert!(screen.contains("╭ Last finished"), "{screen}");
        assert!(screen.contains("14:29"), "{screen}");
    }
}

#[test]
fn the_first_minutes_leave_the_rows_to_the_finished_runs() {
    let seconds = |n: usize| {
        let mut doc = story();
        doc.recent = doc.recent.split_off(doc.recent.len() - n);
        Stage::new(doc).screen(120, 30)
    };
    let signs = ["│ ✓ ●", "│ ✗ ●", "│ ! ●", "│▌✓ ●", "│▌✗ ●"];
    let finished = |screen: &str| {
        let rows = screen
            .lines()
            .filter(|l| signs.iter().any(|s| l.contains(s)));
        rows.count()
    };
    let (early, later) = (seconds(5), seconds(60));
    assert!(machine_box(&early).is_empty(), "{early}");
    assert!(!machine_box(&later).is_empty(), "{later}");
    assert!(later.contains("59 seconds ago"), "{later}");
    assert!(
        finished(&early) > finished(&later),
        "the rows of the box are the finished runs' until then\n{early}\n{later}"
    );
}

#[test]
fn the_oldest_time_stands_under_the_first_column() {
    let mut doc = story();
    doc.recent = doc.recent.split_off(doc.recent.len() - 60);
    let screen = Stage::new(doc).screen(120, 40);
    let find = |text: &str| screen.lines().find(|l| l.contains(text)).expect("a line");
    let cells = |line: &str, to: &str| line.split(to).next().map(|s| s.chars().count());
    // The area's lowest row: every column that has a reading fills some of it.
    let filled = find("72% now").replace(|c| ('▁'..='█').contains(&c), "#");
    assert_eq!(
        cells(&filled, "#"),
        cells(find("59 seconds ago"), "59"),
        "{screen}"
    );
}

#[test]
fn a_clock_that_was_set_back_draws_no_wrong_course() {
    // The newest reading carries an earlier time than the first.
    let points: Vec<Point> = (0..40).map(|s| point(600 - s * 10, Some(4.0))).collect();
    let span = Stretch::of(&points, 40);
    assert_eq!((span.whole_ms, span.columns()), (0, 1));
    let drawn = averages(&points, 40);
    assert!(drawn.iter().flatten().all(|v| *v == 4.0), "{drawn:?}");
    let mut doc = story();
    doc.recent = points;
    let screen = Stage::new(doc).screen(200, 60);
    assert!(!screen.contains("last 10 minutes"), "{screen}");
}
