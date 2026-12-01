use super::*;

const INITIAL: u64 = 4 << 30;

fn sample(i: u64, available: u64, full_usec: u64) -> Reading {
    Reading {
        tick_ms: i * PERIOD_MS,
        available: Some(available),
        totals: Some((full_usec, full_usec)),
    }
}

#[test]
fn two_consecutive_warnings_hold_until_four_clear_intervals() {
    let mut trend = Trend::default();
    assert_eq!(trend.sample(sample(0, INITIAL, 0)), (None, Phase::Clear));
    let (stall, phase) = trend.sample(sample(1, INITIAL - DROP_BYTES, 5_000));
    assert_eq!(phase, Phase::Warning);
    assert_eq!(stall.unwrap().full_usec, 5_000);
    let low = INITIAL - 2 * DROP_BYTES;
    assert_eq!(trend.sample(sample(2, low, 10_000)).1, Phase::Holding);
    let low = low - DROP_BYTES;
    assert_eq!(trend.sample(sample(3, low, 15_000)).1, Phase::Holding);
    for i in 4..7 {
        assert_eq!(trend.sample(sample(i, low, 15_000)).1, Phase::Recovering);
    }
    assert_eq!(trend.sample(sample(7, low, 15_000)).1, Phase::Clear);
}

#[test]
fn counter_reset_missing_sample_and_clock_gap_break_the_series() {
    for invalid in [
        sample(4, INITIAL - 2 * DROP_BYTES, 10_000),
        sample(2, INITIAL - 2 * DROP_BYTES, 0),
        Reading {
            totals: None,
            ..sample(2, INITIAL, 0)
        },
        Reading {
            available: None,
            ..sample(2, INITIAL, 10_000)
        },
    ] {
        let mut trend = Trend::default();
        trend.sample(sample(0, INITIAL, 0));
        assert_eq!(
            trend.sample(sample(1, INITIAL - DROP_BYTES, 5_000)).1,
            Phase::Warning
        );
        assert_eq!(trend.sample(invalid).1, Phase::Clear);
    }
}

#[test]
fn a_lone_warning_clears_and_pressure_during_recovery_holds_again() {
    let mut trend = Trend::default();
    trend.sample(sample(0, INITIAL, 0));
    let low = INITIAL - DROP_BYTES;
    assert_eq!(trend.sample(sample(1, low, 5_000)).1, Phase::Warning);
    assert_eq!(trend.sample(sample(2, low, 5_000)).1, Phase::Clear);
    assert_eq!(
        trend.sample(sample(3, low - DROP_BYTES, 10_000)).1,
        Phase::Warning
    );
    let low = low - 2 * DROP_BYTES;
    assert_eq!(trend.sample(sample(4, low, 15_000)).1, Phase::Holding);
    assert_eq!(trend.sample(sample(5, low, 15_000)).1, Phase::Recovering);
    assert_eq!(
        trend.sample(sample(6, low - DROP_BYTES, 20_000)).1,
        Phase::Holding
    );
}

#[test]
fn stall_or_falling_headroom_alone_does_not_hold() {
    let mut trend = Trend::default();
    trend.sample(sample(0, INITIAL, 0));
    assert_eq!(trend.sample(sample(1, INITIAL, 5_000)).1, Phase::Clear);
    assert_eq!(
        trend.sample(sample(2, INITIAL - DROP_BYTES, 5_000)).1,
        Phase::Clear
    );
}

#[test]
fn a_hold_checks_the_clock_boot_and_both_memory_readings() {
    let signal = Signal {
        boot: "boot".into(),
        tick_ms: 1_000,
        available: Some(INITIAL),
        phase: Phase::Holding,
    };
    assert!(signal.hold("boot", 1_750, INITIAL, INITIAL));
    assert!(!signal.hold("boot", 1_751, INITIAL, INITIAL));
    assert!(!signal.hold("other", 1_750, INITIAL, INITIAL));
    assert!(!signal.hold("boot", 999, INITIAL, INITIAL));
    assert!(!signal.hold("boot", 1_750, INITIAL + (513 << 20), INITIAL));
    assert!(!signal.hold("boot", 1_750, INITIAL, INITIAL - (513 << 20)));
}
