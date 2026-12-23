//! The boot clock the queue's live timestamps use.

/// Milliseconds since boot, including suspend. Used only for live queue timestamps.
pub(crate) fn boot_ms() -> u64 {
    fastgate_base::time::boot_ms()
}

#[cfg(test)]
mod tests {
    use super::boot_ms;
    use std::time::{Duration, Instant};

    /// The CPU is measured over a quarter of a second. A clock of whole seconds calls that 0 s or 1 s.
    #[test]
    fn a_short_window_has_its_real_length() {
        let (from, started) = (boot_ms(), Instant::now());
        std::thread::sleep(Duration::from_millis(250));
        let (counted, real) = (boot_ms() - from, started.elapsed());
        let off = u128::from(counted).abs_diff(real.as_millis());
        assert!(off <= 40, "{counted} ms counted in {real:?}");
    }
}
