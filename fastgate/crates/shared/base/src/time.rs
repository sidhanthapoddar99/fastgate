//! Wall-clock helpers: a time since the Unix epoch, the clock every record's times use so
//! processes agree, a duration in whole milliseconds, and a name made of the time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch, or 0 for a clock set before 1970.
pub fn now_ms() -> u64 {
    unix_ms(SystemTime::now()).unwrap_or(0)
}

/// `at` in milliseconds since the Unix epoch. `None` for a time before 1970.
pub fn unix_ms(at: SystemTime) -> Option<u64> {
    at.duration_since(UNIX_EPOCH).ok().map(millis)
}

/// `at` in whole seconds and nanoseconds since the Unix epoch, as the times of files are compared.
/// `None` for a time before 1970: what that means is for the caller to say.
pub fn unix(at: SystemTime) -> Option<(i64, i64)> {
    let since = at.duration_since(UNIX_EPOCH).ok()?;
    let seconds = i64::try_from(since.as_secs()).ok()?;
    Some((seconds, since.subsec_nanos().into()))
}

/// Milliseconds since this boot, including the time the machine slept. Every process of the machine
/// reads the same, so a time on it can be told to another one.
#[cfg(unix)]
pub fn boot_ms() -> u64 {
    // Only Linux stops its monotonic clock while the machine sleeps, and has another that runs on.
    #[cfg(target_os = "linux")]
    let clock = rustix::time::ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = rustix::time::ClockId::Monotonic;
    let now = rustix::time::clock_gettime(clock);
    (now.tv_sec as u64)
        .saturating_mul(1_000)
        .saturating_add((now.tv_nsec as u64) / 1_000_000)
}

/// Milliseconds since this boot, including the time the machine slept.
#[cfg(windows)]
pub fn boot_ms() -> u64 {
    winsafe::GetTickCount64()
}

/// A name that no other call has, in this process or another one: the time in nanoseconds, this
/// process's ID and a count. The time keeps it apart from what an earlier process of that ID left.
pub fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let (nanos, process) = (now.unwrap_or_default().as_nanos(), std::process::id());
    format!("{nanos}-{process}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A duration in whole milliseconds, saturating at `u64::MAX`.
pub fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millis_truncates_and_saturates() {
        assert_eq!(millis(Duration::from_micros(1_999)), 1);
        assert_eq!(millis(Duration::from_secs(3)), 3_000);
        assert_eq!(millis(Duration::MAX), u64::MAX);
    }

    #[test]
    fn a_time_before_1970_has_no_number() {
        let at = UNIX_EPOCH + Duration::new(5, 6_000_007);
        assert_eq!((unix(at), unix_ms(at)), (Some((5, 6_000_007)), Some(5_006)));
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!((unix(before), unix_ms(before)), (None, None));
    }

    #[test]
    fn a_unique_name_is_the_time_the_process_and_a_count() {
        let (one, other) = (unique(), unique());
        assert_ne!(one, other);
        let parts: Vec<u128> = one.split('-').map(|part| part.parse().unwrap()).collect();
        assert_eq!((parts.len(), parts[1]), (3, std::process::id().into()));
    }

    #[test]
    fn now_is_after_2020_and_does_not_go_back() {
        let first = now_ms();
        assert!(first > 1_577_836_800_000, "{first}");
        assert!(now_ms() >= first);
    }
}
