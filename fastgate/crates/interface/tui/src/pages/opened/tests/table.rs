//! The table under the time line: its numbers, how many rows of it stand, and what the mouse and
//! the keys do to it. Read off the screen as a person does.

use super::stopped::{newer, unknown};
use super::{FULL, SIZES, WIDE, fourteen, friday, inside, opened, says};
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::{CommandRun, Part, Status, TargetCost};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
/// High enough for every row that a table can have.
const HIGH: (u16, u16) = (160, 90);

/// The lines of the table, from its heading to its last row, each with its line on the screen.
fn table(screen: &str) -> Vec<(u16, String)> {
    let lines = (0u16..).zip(screen.lines());
    let mut lines = lines.filter_map(|(y, line)| Some((y, inside(line)?.to_owned())));
    let head = lines.by_ref().find(|(_, line)| line.contains("Checks  "));
    let mut found: Vec<_> = head.into_iter().collect();
    for (y, line) in lines {
        let last = line.contains("whole run");
        found.push((y, line));
        if last {
            return found;
        }
    }
    Vec::new()
}

/// The words of a row, without its mark, from its name on.
fn words(row: &str) -> Vec<&str> {
    let row = row.trim_start_matches([' ', '▌', '▎']);
    row.split("  ")
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .collect()
}

/// The names of the rows between the heading and the last one.
fn names(screen: &str) -> Vec<String> {
    let table = table(screen);
    let rows = table.iter().skip(1).map(|(_, line)| words(line)[0]);
    // How many rows are out of view, `6 more below`, begins with its number.
    let own =
        |name: &&str| !name.starts_with('─') && !name.starts_with(|c: char| c.is_ascii_digit());
    let rows = rows.filter(own).filter(|name| *name != "whole run");
    rows.map(str::to_owned).collect()
}

/// Where the table's row of this name stands.
fn at(screen: &str, name: &str) -> (u16, u16) {
    let found = table(screen).into_iter().find(|(_, l)| words(l)[0] == name);
    let (y, _) = found.unwrap_or_else(|| panic!("no row {name:?} in the table of\n{screen}"));
    (60, y)
}

/// Where the bar of this name stands. The bars come first.
fn bar(screen: &str, name: &str) -> (u16, u16) {
    let found = (0u16..).zip(screen.lines()).find(|(_, line)| {
        let line = inside(line).unwrap_or_default();
        words(line).first() == Some(&name)
    });
    (60, found.expect("its bar").0)
}

fn at_size(change: impl FnOnce(&mut CommandRun), size: (u16, u16)) -> (Stage, String) {
    let stage = opened(friday(change), size, None);
    let screen = stage.screen(size.0, size.1);
    (stage, screen)
}

fn moved(stage: &mut Stage, size: (u16, u16), to: (u16, u16)) -> String {
    stage.mouse(MouseEventKind::Moved, to);
    stage.screen(size.0, size.1)
}

/// The names of the rows with a mark, in the bars and in the table.
fn marked(screen: &str) -> Vec<String> {
    let rows = screen
        .lines()
        .skip_while(|line| !line.contains("╭ [Time line] "));
    let rows = rows.filter_map(inside);
    let rows = rows.filter(|line| line.trim_start().starts_with('▌'));
    rows.map(|line| words(line)[0].to_owned()).collect()
}

#[test]
fn the_heading_is_the_legend_and_every_row_adds_up() {
    let (_, screen) = at_size(|_| (), HIGH);
    let table = table(&screen);
    let row = |n: usize| words(&table[n].1);
    let head = ["Checks", "Threads", "· Wait", "▓ Build", "█ Test"];
    assert_eq!(row(0)[..5], head, "{screen}");
    let rest = ["░▒ Other", "Total", "Memory", "Written", "Note"];
    assert_eq!(row(0)[5..], rest, "{screen}");
    let rows: Vec<_> = (1..table.len()).map(row).collect();
    let api = ["api", "9.4", "—", "1m 52s", "1m 04s", "—", "2m 56s"];
    assert_eq!(rows[0][..7], api);
    assert_eq!(rows[0][7..], ["7.8 GiB", "9.6 GB"], "{screen}");
    assert_eq!(rows[1][..7], ["web", "9.0", "—", "21s", "31s", "—", "52s"]);
    // A check counts as a test.
    assert_eq!(rows[2][2..7], ["—", "—", "9s", "—", "9s"], "{screen}");
    let whole = ["whole run", "12.2", "18s", "1m 52s", "1m 04s", "12s"];
    assert_eq!(rows[4][..6], whole, "{screen}");
    // The run counts each moment once, and what its other time was stands beside it.
    let used = ["3m 26s", "8.9 GiB", "11.4 GB"];
    assert_eq!(rows[4][6..9], used, "{screen}");
    let note = "waited for memory, got ready 8s, finished up 4s";
    assert_eq!(rows[4][9..], [note], "{screen}");
}

#[test]
fn what_was_not_recorded_is_said_and_is_never_a_zero() {
    let change = |run: &mut CommandRun| {
        let api = &mut run.targets[0];
        (api.cpu, api.phases) = (unknown(), unknown());
        api.kind = "test".into();
        let mut never = run.targets[1].clone();
        (never.target, never.status) = ("late".into(), "not_run".into());
        (never.wall_ms, never.start_ms, never.end_ms) = (0, None, None);
        run.targets.push(never);
        run.parts = unknown();
    };
    let (_, screen) = at_size(change, HIGH);
    let table = table(&screen);
    let row = |name: &str| {
        let found = table.iter().map(|(_, line)| words(line));
        let mut found = found.filter(|words| words[0] == name);
        found
            .next()
            .unwrap_or_else(|| panic!("no {name}\n{screen}"))
    };
    let api = row("api");
    assert_eq!(api[1..6], ["unknown"; 5], "{screen}");
    assert_eq!(api[6], "2m 56s");
    assert_eq!(api[9], "its build and test times are unknown");
    assert_eq!(row("late")[1..9], ["—"; 8], "{screen}");
    assert_eq!(row("late")[9], "it never started", "{screen}");
    let whole = row("whole run");
    // Nobody recorded how long it built and tested, so its busy threads are not known either.
    assert_eq!(whole[1..6], ["unknown"; 5], "{screen}");
}

/// The rows of the table, its heading and its last row included.
fn rows(screen: &str) -> usize {
    match table(screen).len() {
        0 => 0,
        // Without the rule over the last row.
        lines => lines - 1,
    }
}

#[test]
fn it_has_four_to_ten_rows_or_is_left_out() {
    let mut seen = Vec::new();
    for height in 24..=HIGH.1 {
        let (_, screen) = at_size(fourteen, (120, height));
        let rows = rows(&screen);
        assert!(rows == 0 || (4..=10).contains(&rows), "{rows}\n{screen}");
        says(&screen, &["▌ api", "╭ Log of api"]);
        seen.push(rows);
    }
    assert!(seen.is_sorted(), "more room, never fewer rows: {seen:?}");
    assert_eq!((seen[0], *seen.last().expect("sizes")), (0, 10));
    assert!(seen.contains(&4), "{seen:?}");
}

#[test]
fn a_table_with_fewer_rows_takes_no_more_lines_than_it_has() {
    let one = |run: &mut CommandRun| {
        run.targets.truncate(1);
        if let Part::Read(parts) = &mut run.parts {
            (parts.waited_ms, parts.ready_ms, parts.finished_ms) = (0, 0, 0);
        }
    };
    let (_, screen) = at_size(one, HIGH);
    assert_eq!(names(&screen), ["api"], "{screen}");
    says(&screen, &["whole run"]);
}

#[test]
fn what_is_out_of_view_is_counted_and_the_table_follows_the_chosen_target() {
    let (mut stage, screen) = at_size(fourteen, HIGH);
    // Fourteen targets, of which eight are in view.
    assert_eq!(names(&screen).len(), 8, "{screen}");
    says(&screen, &["  6 more below  ", "14 checks"]);
    assert!(!screen.contains("more above"), "{screen}");
    let ruled = |line: &&str| line.contains("more below") && line.contains('─');
    assert!(
        !screen.lines().any(|line| ruled(&line)),
        "words on a line\n{screen}"
    );
    for _ in 0..14 {
        stage.press("tab");
        let screen = stage.screen(HIGH.0, HIGH.1);
        let marked = marked(&screen);
        assert_eq!(marked.len(), 2, "its bar and its row\n{screen}");
        assert_eq!(marked[0], marked[1], "{screen}");
        assert_eq!(names(&screen).len(), 8, "{screen}");
        says(&screen, &["Checks  ", "whole run"]);
    }
}

#[test]
fn the_wheel_moves_the_rows_and_leaves_the_log_and_the_ends_alone() {
    let (mut stage, screen) = at_size(fourteen, HIGH);
    // Over the heading, where no box of the mouse covers a row.
    let over = at(&screen, "Checks");
    let log = |screen: &str| screen.split("╭ Log of").nth(1).map(str::to_owned);
    let first = names(&screen);
    stage.mouse(MouseEventKind::ScrollDown, over);
    let down = stage.screen(HIGH.0, HIGH.1);
    assert_eq!(names(&down)[..7], first[1..], "one row on\n{down}");
    says(&down, &["  1 more above  ", "  5 more below  "]);
    assert_eq!(log(&down), log(&screen), "the log stays");
    for _ in 0..30 {
        stage.mouse(MouseEventKind::ScrollDown, over);
    }
    let end = stage.screen(HIGH.0, HIGH.1);
    says(&end, &["  6 more above  ", "part-12", "whole run"]);
    assert!(!end.contains("more below"), "{end}");
    // Away from the box, the table follows the chosen target again.
    assert_eq!(names(&moved(&mut stage, HIGH, (0, 0))), first);
}

#[test]
fn a_bar_marks_its_row_and_a_row_marks_its_bar() {
    let (mut stage, screen) = at_size(|_| (), HIGH);
    assert_eq!(marked(&screen), ["api", "api"], "the chosen one\n{screen}");
    for place in [bar(&screen, "web"), at(&screen, "web")] {
        let over = moved(&mut stage, HIGH, place);
        assert_eq!(marked(&over), ["web", "web"], "{over}");
    }
    for place in [bar(&screen, "whole run"), at(&screen, "whole run")] {
        let over = moved(&mut stage, HIGH, place);
        assert_eq!(marked(&over), ["whole run", "whole run"], "{over}");
    }
    let away = moved(&mut stage, HIGH, (0, 0));
    assert_eq!(marked(&away), ["api", "api"], "{away}");
}

#[test]
fn a_bar_whose_row_is_out_of_view_brings_it_there() {
    let (mut stage, screen) = at_size(fourteen, HIGH);
    let last = names(&screen).last().expect("a row").clone();
    let bars = screen.lines().filter_map(inside).map(words);
    let bars = bars.filter_map(|words| words.first().map(|w| (*w).to_owned()));
    let hidden = bars
        .take_while(|name| name != "Checks")
        .filter(|name| name.starts_with("part-") && !names(&screen).contains(name))
        .last();
    let hidden = hidden.expect("a bar without its row");
    let over = moved(&mut stage, HIGH, bar(&screen, &hidden));
    assert_eq!(marked(&over), [hidden.as_str(), hidden.as_str()], "{over}");
    assert_ne!(names(&over).last(), Some(&last), "{over}");
}

#[test]
fn a_click_chooses_the_target_of_a_row_and_of_a_bar() {
    let (mut stage, screen) = at_size(|_| (), HIGH);
    says(&screen, &["╭ Log of api"]);
    stage.mouse(CLICK, at(&screen, "web"));
    let web = stage.screen(HIGH.0, HIGH.1);
    says(&web, &["╭ Log of web"]);
    let web = moved(&mut stage, HIGH, (0, 0));
    assert_eq!(marked(&web), ["web", "web"], "{web}");
    stage.mouse(CLICK, bar(&web, "api"));
    says(&stage.screen(HIGH.0, HIGH.1), &["╭ Log of api"]);
    // Nothing to choose, and nothing else happens.
    stage.mouse(CLICK, at(&screen, "whole run"));
    says(&stage.screen(HIGH.0, HIGH.1), &["╭ Log of api"]);
}

#[test]
fn a_click_leaves_the_rows_where_they_are_under_the_mouse() {
    let (mut stage, screen) = at_size(fourteen, HIGH);
    let over = at(&screen, "api");
    for _ in 0..4 {
        stage.mouse(MouseEventKind::ScrollDown, over);
    }
    let state = |stage: &mut Stage| {
        let run = stage.app().mode.opened().expect("an opened run");
        (run.table_top, run.target)
    };
    assert_eq!(state(&mut stage), (Some(4), 0));
    stage.mouse(CLICK, over);
    assert_eq!(
        state(&mut stage),
        (Some(4), 4),
        "the row that came under it"
    );
}

#[test]
fn the_mouse_over_a_row_says_all_that_the_table_leaves_out() {
    let change = |run: &mut CommandRun| {
        let api = &mut run.targets[0];
        if let Part::Read(cpu) = &mut api.cpu {
            cpu.waiting_ms = Some(3_800);
        }
        if let Part::Read(phases) = &mut api.phases {
            phases.lock_wait_ms = Some(5_000);
        }
        api.placement = Some("disk".into());
        api.placement_reason = Some("no RAM cache limit is set".into());
    };
    let (mut stage, screen) = at_size(change, HIGH);
    says(&screen, &["Note", "waited 5s for another build"]);
    let api = moved(&mut stage, HIGH, at(&screen, "api"));
    for told in [
        "1m 52s on disk: no RAM cache limit",
        "5s of the build waited for another build",
        "9.4 busy on average",
        "3.8s in which none of its processes ran",
        "13.1 GiB",
        "9.6 GB",
    ] {
        assert!(api.contains(told), "no {told:?} in\n{api}");
    }
    let whole = moved(&mut stage, HIGH, at(&screen, "whole run"));
    for told in [
        "on its own clock",
        "12.2 busy on average, over the 2m 56s that it",
        "built and tested",
        "side by side",
        "It waited for memory.",
        "Got ready",
    ] {
        assert!(whole.contains(told), "no {told:?} in\n{whole}");
    }
    // A bar has its row for that, so nothing covers the table.
    let bar = moved(&mut stage, HIGH, bar(&screen, "api"));
    assert!(!bar.contains("in which none"), "{bar}");
}

/// Two targets of one run that build in one folder take turns there, before the time of the second.
#[test]
fn a_target_that_took_its_turn_in_a_build_folder_says_so() {
    let change = |run: &mut CommandRun| {
        let held = &mut run.targets[0].held;
        (held.queued_ms, held.queued_for) = (Some(41_000), Some("builds".into()));
    };
    let (mut stage, screen) = at_size(change, HIGH);
    says(&screen, &["Note", "waited 41s for another build"]);
    let api = moved(&mut stage, HIGH, at(&screen, "api"));
    says(&api, &["Before it", "41s for another build"]);
}

#[test]
fn without_room_for_the_table_a_bar_says_it_all() {
    let (mut stage, screen) = at_size(|_| (), (80, 24));
    assert_eq!(table(&screen), [], "{screen}");
    let over = moved(&mut stage, (80, 24), bar(&screen, "api"));
    says(&over, &["9.4 busy on average"]);
}

/// The lines of the screen whose ground is that of a selected row, from its mark to the edge.
fn lit(stage: &Stage, theme: &Theme, (width, height): (u16, u16)) -> Vec<u16> {
    let buffer = stage.styled(width, height);
    let ground = theme.selected().bg.expect("a ground");
    let lit = |x: u16, y: u16| buffer[(x, y)].style().bg == Some(ground);
    // Past the menu, up to the box's right edge.
    let whole = |y: &u16| (30..width - 4).all(|x| lit(x, *y));
    (0..height).filter(whole).collect()
}

#[test]
fn both_rows_are_lit_over_their_whole_width_in_every_theme_with_a_ground() {
    let themes = Scheme::ALL.map(Theme::exact);
    let grounds = themes.iter().filter(|t| t.selected().bg.is_some());
    for theme in grounds {
        let mut stage = opened(friday(|_| ()), HIGH, None).theme(*theme);
        let screen = stage.screen(HIGH.0, HIGH.1);
        let (bar, row) = (bar(&screen, "web"), at(&screen, "web"));
        for place in [bar, row] {
            stage.mouse(MouseEventKind::Moved, place);
            assert_eq!(lit(&stage, theme, HIGH), [bar.1, row.1], "{screen}");
        }
    }
}

/// Each line of the table is as wide as its box at most, and says each number whole.
#[test]
fn no_number_is_cut_at_any_size() {
    let long = |run: &mut CommandRun| {
        fourteen(run);
        run.targets[1].target = "a-target-with-a-name-that-is-far-too-long-for-its-column".into();
    };
    for (width, height) in SIZES
        .into_iter()
        .chain([(80, 60), (90, 60), (100, 60), FULL, WIDE])
    {
        let (_, screen) = at_size(long, (width, height));
        let table = table(&screen);
        let Some((_, last)) = table.last() else {
            assert!(height < 40, "{screen}");
            continue;
        };
        let whole = words(last);
        assert_eq!(whole.first(), Some(&"whole run"), "{screen}");
        for number in ["18s", "1m 52s", "1m 04s", "12s", "GiB"] {
            assert!(last.contains(number), "no {number:?} in\n{screen}");
        }
        // The total gives way first, because it stands beside the bar.
        let bar = screen.lines().find(|line| line.contains("whole run"));
        assert!(bar.expect("its bar").contains("3m 26s"), "{screen}");
        assert!(width == 80 || last.contains("GB"), "{screen}");
        for (_, line) in &table {
            let numbers = line.trim_start_matches([' ', '▌']);
            assert!(!numbers.trim_end().ends_with('…'), "{line}\n{screen}");
        }
    }
}

fn stopped() -> Status {
    friday(|run| {
        let web: TargetCost = run.targets[1].clone();
        newer(run);
        run.targets.insert(0, web);
    })
}

#[test]
fn a_run_stopped_too_early_has_no_table_and_one_with_a_result_has() {
    let screen = opened(friday(newer), HIGH, None).screen(HIGH.0, HIGH.1);
    assert_eq!(table(&screen), [], "{screen}");
    let screen = opened(stopped(), HIGH, None).screen(HIGH.0, HIGH.1);
    says(&screen, &["it was stopped, its parts are unknown"]);
}

#[test]
fn the_run_of_the_story_shows_its_table_at_a_common_size() {
    let mut stage = Stage::new(story());
    stage.styled(FULL.0, FULL.1);
    stage.press(&format!("3 >harbor {} enter", "down ".repeat(6)));
    let screen = stage.screen(FULL.0, FULL.1);
    assert!((4..=10).contains(&rows(&screen)), "{screen}");
}
