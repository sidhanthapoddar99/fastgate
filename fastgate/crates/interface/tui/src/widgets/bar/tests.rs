use super::*;
use crate::theme::Scheme;
use crate::widgets::plain;

fn t() -> Theme {
    Theme::exact(Scheme::Violet)
}

#[test]
fn a_little_shows_and_almost_all_is_not_all() {
    let t = t();
    let b = |share, cells| plain(&bar(&t, share, cells));
    assert_eq!(b(Some(0.0), 4), "────");
    assert_eq!(b(Some(0.0001), 4), "╸───");
    assert_eq!(b(Some(0.5), 4), "━━──");
    assert_eq!(b(Some(0.999), 4), "━━━╸");
    assert_eq!(b(Some(1.0), 4), "━━━━");
    assert_eq!(b(Some(7.0), 4), "━━━━");
    assert_eq!(b(None, 9), "unknown╌╌");
    assert_eq!(b(None, 4), "unk…");
    assert_eq!(b(Some(f64::NAN), 9), "unknown╌╌");
    assert_eq!(b(Some(0.3), 1), "╸");
    assert_eq!(b(Some(0.999), 1), "╸", "one cell of almost all is not all");
    assert_eq!(b(Some(0.3), 0), "");
}

#[test]
fn a_late_run_ends_in_marks_and_one_without_a_usual_time_has_no_bar() {
    let t = t();
    let a = |now, usual, cells| plain(&against(&t, now, usual, cells));
    assert_eq!(a(41, Some(30), 18), "━━━━━━━━━━━━━━━━━!");
    // The part past the usual time is in the colour of slower, and the `!` says so in words.
    let late = against(&t, 41, Some(30), 18);
    let within: usize = late
        .iter()
        .filter(|s| s.style == t.style(Role::Info))
        .map(|s| s.content.chars().count())
        .sum();
    assert_eq!(within, 13, "the usual time is 30 of 41");
    assert_eq!(a(30, Some(30), 4), "━━━━", "on time is not late");
    assert_eq!(
        a(1_000_001, Some(1_000_000), 4),
        "━━━!",
        "a little late shows"
    );
    assert_eq!(a(50, None, 4), "    ");
    assert_eq!(a(50, Some(0), 4), "    ");
    assert_eq!(a(9, Some(3), 1), "!");
}

#[test]
fn the_cells_of_any_parts_add_up_and_every_part_of_a_percent_shows() {
    let mut seed = 7u64;
    let mut next = |most: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % most
    };
    for _ in 0..500 {
        let size = [10, 1_000, 1_000_000][next(3) as usize];
        let parts: Vec<u64> = (0..5).map(|_| next(size)).collect();
        let cells = next(120) as u16 + 5;
        let got = allot(&parts, cells);
        let whole: u64 = parts.iter().sum();
        if whole == 0 {
            continue;
        }
        assert_eq!(got.iter().sum::<u16>(), cells, "{parts:?}");
        for (part, n) in parts.iter().zip(&got) {
            assert!(
                *part * 100 < whole || *n > 0,
                "{parts:?} in {cells}: {got:?}"
            );
            assert!(*part > 0 || *n == 0, "nothing takes no room");
        }
    }
    assert_eq!(allot(&[0, 0], 9), [0, 0]);
    assert_eq!(allot(&[5, 5, 5], 1).iter().sum::<u16>(), 1);
}

#[test]
fn a_run_reads_as_its_five_fills_in_order() {
    // Without colour each part has its own fill.
    let t = Theme::plain(Scheme::Violet);
    let parts = CommandParts {
        waited_ms: 12,
        ready_ms: 9,
        built_ms: 88,
        tested_ms: 47,
        finished_ms: 5,
    };
    assert_eq!(plain(&phases(&t, &parts, 26)), "··░▓▓▓▓▓▓▓▓▓▓▓▓▓▓████████▒");
    assert_eq!(plain(&phases(&t, &CommandParts::default(), 3)), "───");
    assert_eq!(plain(&phases(&t, &parts, 0)), "");
    assert_eq!(plain(&split(&t, 2, 1, 4, 8)), "▓▓▓▓██──");
    assert_eq!(plain(&split(&t, 3, 3, 1, 4)), "▓▓██", "more than the whole");
    assert_eq!(plain(&split(&t, 0, 0, 0, 2)), "──");
}

#[test]
fn a_lane_starts_at_its_time_and_the_shortest_part_shows() {
    use Phase::{Built, Finished, Tested, Waited};
    let t = Theme::plain(Scheme::Violet);
    let l = |start, parts: &[(Phase, u64)], cells| plain(&lane(&t, start, parts, 100, cells));
    assert_eq!(l(20, &[(Built, 30), (Tested, 40)], 10), "  ▓▓▓████ ");
    assert_eq!(l(0, &[(Waited, 1)], 10), "·         ");
    assert_eq!(l(99, &[(Finished, 1)], 10), "         ▒", "at the very end");
    assert_eq!(l(0, &[(Built, 1), (Tested, 99)], 5), "▓████");
    assert_eq!(l(0, &[], 3), "   ");
    assert_eq!(l(0, &[(Built, 10)], 0), "");
    assert_eq!(l(0, &[(Built, 900)], 4), "▓▓▓▓", "longer than the scale");
}

#[test]
fn with_colour_every_part_is_a_bar_that_leaves_the_top_of_its_cell_free() {
    let t = t();
    let parts = CommandParts {
        waited_ms: 10,
        ready_ms: 10,
        built_ms: 10,
        tested_ms: 10,
        finished_ms: 10,
    };
    let spans = phases(&t, &parts, 10);
    assert_eq!(plain(&spans), "▆".repeat(10));
    let colours: Vec<_> = spans.iter().map(|s| s.style.fg).collect();
    let mut apart = colours.clone();
    apart.dedup();
    assert_eq!(apart.len(), 5, "each part in its own colour: {colours:?}");
}

#[test]
fn every_part_of_a_run_has_a_cell_at_its_place_however_short_it_was() {
    let of = |parts: [u64; 5], whole: u64, cells: u16| -> Vec<(u16, u16)> {
        let [waited_ms, ready_ms, built_ms, tested_ms, finished_ms] = parts;
        let parts = CommandParts {
            waited_ms,
            ready_ms,
            built_ms,
            tested_ms,
            finished_ms,
        };
        let places = places(&parts, whole, cells);
        places.iter().map(|(_, at)| (at.start, at.end)).collect()
    };
    let all = [(0, 2), (2, 3), (3, 6), (6, 9), (9, 10)];
    assert_eq!(of([20, 10, 30, 30, 10], 100, 10), all);
    // Two short ones at the start push the next, and one at the end takes a cell from the last.
    let short = [(0, 1), (1, 2), (2, 5), (5, 9), (9, 10)];
    assert_eq!(of([1, 1, 48, 49, 1], 100, 10), short);
    // One that took no time has none, and time that no part names stays empty.
    assert_eq!(of([0, 0, 0, 50, 0], 100, 10), [(0, 5)]);
    assert_eq!(
        of([1, 1, 1, 1, 1], 5, 0)
            .iter()
            .filter(|p| p.0 < p.1)
            .count(),
        0
    );
}
