//! The scale over a time line: where it starts and ends, round times between, and where the run
//! usually ends.

use crate::fmt;

/// Round steps, in milliseconds.
const STEPS: [u64; 14] = [
    1_000, 2_000, 5_000, 10_000, 20_000, 30_000, 60_000, 120_000, 300_000, 600_000, 1_200_000,
    1_800_000, 3_600_000, 7_200_000,
];
/// A round time every this many columns at most.
const APART: u64 = 14;

/// Exactly `cells` wide. Each time stands where its moment is, the last one ends at the end.
pub(super) fn axis(whole: u64, usual: Option<u64>, cells: u16) -> String {
    let width = usize::from(cells);
    let mut row = vec![' '; width];
    let at = |ms: u64| (ms as f64 / whole.max(1) as f64 * width as f64).round() as usize;
    put(&mut row, 0, "0s", 1);
    let end = fmt::took(whole);
    put(&mut row, width.saturating_sub(end.len()), &end, 1);
    if let Some(usual) = usual.filter(|u| *u < whole) {
        let x = at(usual).min(width.saturating_sub(1));
        let before = x.checked_sub("usual ".len());
        let put_left = before.is_some_and(|from| put(&mut row, from, "usual ▾", 0));
        if !put_left && !put(&mut row, x, "▾ usual", 1) {
            put(&mut row, x, "▾", 0);
        }
    }
    let least = whole * APART / u64::from(cells.max(1));
    if let Some(step) = STEPS.into_iter().find(|s| *s >= least) {
        for ms in (1..).map(|n| n * step).take_while(|ms| *ms < whole) {
            put(&mut row, at(ms), &fmt::took(ms), 1);
        }
    }
    row.into_iter().collect()
}

/// Writes the text when its place is free, and one column before it and `after` columns behind it.
fn put(row: &mut [char], from: usize, text: &str, after: usize) -> bool {
    let to = from + text.chars().count();
    let around = from.saturating_sub(1)..(to + after).min(row.len());
    if to > row.len() || row[around].iter().any(|c| *c != ' ') {
        return false;
    }
    for (cell, c) in row[from..to].iter_mut().zip(text.chars()) {
        *cell = c;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_time_stands_at_its_moment_and_none_covers_another() {
        let of = axis(200_000, None, 60);
        assert_eq!(of.chars().count(), 60);
        assert!(of.starts_with("0s") && of.ends_with(" 3m 20s"), "{of}");
        assert_eq!(of.find("1m 00s"), Some(18), "{of}");
        let usual = axis(206_000, Some(164_000), 60);
        let mark = usual.chars().position(|c| c == '▾');
        assert_eq!(mark, Some(48), "{usual}");
        assert!(usual.contains("usual ▾"), "{usual}");
        // It stands next to the end and not under it.
        let late = axis(206_000, Some(182_000), 56);
        assert!(late.ends_with(" usual ▾3m 26s"), "{late}");
    }

    #[test]
    fn a_usual_time_past_the_end_and_a_run_of_0_ms_have_no_mark() {
        assert!(!axis(60_000, Some(90_000), 40).contains('▾'));
        assert_eq!(axis(0, None, 12), "0s       0ms");
        assert_eq!(axis(1_000, None, 0), "");
    }
}
