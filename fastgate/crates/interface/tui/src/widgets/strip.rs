//! Small charts: one cell per day.

/// Up to three quarters of a cell, so strips on lines one under the other stay apart.
const STEPS: [&str; 7] = [" ", "▁", "▂", "▃", "▄", "▅", "▆"];
const TOP: usize = STEPS.len() - 1;
/// The step that stands for the days before, low enough to leave more steps for slower days.
const LEVEL: f64 = 3.0;
const NO_RUN: &str = "·";

/// From zero to the highest. `▁` is 0, and everything above it is higher. `·` is a day with
/// nothing to say.
pub(crate) fn from_zero(values: &[Option<u64>]) -> String {
    let top = values.iter().flatten().copied().max().unwrap_or(0);
    let step = |v: u64| match v {
        0 => 1,
        _ => 1 + (v as f64 / top as f64 * (TOP - 1) as f64).ceil() as usize,
    };
    values
        .iter()
        .map(|v| v.map_or(NO_RUN, |v| STEPS[step(v).min(TOP)]))
        .collect()
}

/// `▃` is `before`, each step 10 %. Without one, the middle of the days themselves.
pub(crate) fn around(values: &[Option<u64>], before: Option<u64>) -> String {
    let own = || {
        let mut known: Vec<u64> = values.iter().flatten().copied().collect();
        known.sort_unstable();
        known.get(known.len().saturating_sub(1) / 2).copied()
    };
    let Some(level) = before.filter(|b| *b > 0).or_else(own).filter(|b| *b > 0) else {
        return values
            .iter()
            .map(|v| v.map_or(NO_RUN, |_| STEPS[LEVEL as usize]))
            .collect();
    };
    let step = |v: u64| {
        let moved = ((v as f64 / level as f64 - 1.0) * 10.0).round();
        (LEVEL + moved).clamp(1.0, TOP as f64) as usize
    };
    values
        .iter()
        .map(|v| v.map_or(NO_RUN, |v| STEPS[step(v)]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_zero_shows_a_0_a_gap_and_the_highest_apart() {
        assert_eq!(from_zero(&[Some(0), None, Some(1), Some(700)]), "▁·▂▆");
        assert_eq!(from_zero(&[Some(0), Some(0)]), "▁▁");
        assert_eq!(from_zero(&[]), "");
        assert_eq!(from_zero(&[Some(9)]), "▆");
    }

    #[test]
    fn a_steady_target_is_flat_and_a_slower_one_climbs() {
        let flat = [Some(99), Some(101), None, Some(100)];
        assert_eq!(around(&flat, Some(100)), "▃▃·▃");
        let slower = [151, 154, 158, 169, 190, 194, 192].map(Some);
        assert_eq!(around(&slower, Some(131)), "▅▅▅▆▆▆▆");
        assert_eq!(around(&[Some(1)], Some(100)), "▁");
        assert_eq!(around(&flat, None), "▃▃·▃", "against its own middle");
        assert_eq!(around(&[None, None], None), "··");
        assert_eq!(around(&[Some(0)], Some(0)), "▃");
    }
}
