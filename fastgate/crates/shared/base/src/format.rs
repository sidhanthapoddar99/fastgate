//! Numbers written for people. Every view that shows a byte count or a duration uses these, so
//! the same value reads the same everywhere.

/// A byte count for people: the largest binary unit that keeps it at or above 1, with one decimal.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A number of threads on average: `12`, or `9.3` for one that is not whole.
pub fn threads(n: f64) -> String {
    let text = format!("{n:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

/// What a warning costs, such as `2.0 GiB`, `4.2s` or `1 file`.
pub fn cost(cost: fastgate_diag::Cost) -> String {
    use fastgate_diag::Cost;
    match cost {
        Cost::Bytes(n) => bytes(n),
        Cost::Ms(n) => duration(n),
        Cost::Files(1) => "1 file".to_owned(),
        Cost::Files(n) => format!("{n} files"),
    }
}

/// A duration in milliseconds for people: `850ms` below a second, `4.2s` below ten seconds, `38s`
/// below a minute, `1m02s` below an hour, else `2h05m`. Seconds and minutes are cut, never rounded
/// up, so a duration never reads longer than it was.
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match ms {
        0..1_000 => format!("{ms}ms"),
        1_000..10_000 => format!("{:.1}s", ms as f64 / 1000.0),
        10_000..60_000 => format!("{s}s"),
        60_000..3_600_000 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bytes_read_in_binary_units() {
        assert_eq!(super::bytes(512), "512 B");
        assert_eq!(super::bytes(4 << 20), "4.0 MiB");
        assert_eq!(super::bytes(384 << 20), "384.0 MiB");
        assert_eq!(super::bytes(3 << 29), "1.5 GiB");
        assert_eq!(super::bytes(16 << 30), "16.0 GiB");
    }

    #[test]
    fn threads_have_a_decimal_only_when_they_need_one() {
        let told = [12.0, 9.333, 11.98].map(super::threads);
        assert_eq!(told, ["12", "9.3", "12"]);
    }

    #[test]
    fn a_cost_reads_in_its_own_unit() {
        use fastgate_diag::Cost;
        assert_eq!(super::cost(Cost::Bytes(3 << 29)), "1.5 GiB");
        assert_eq!(super::cost(Cost::Ms(4_200)), "4.2s");
        assert_eq!(super::cost(Cost::Files(1)), "1 file");
        assert_eq!(super::cost(Cost::Files(7)), "7 files");
    }

    #[test]
    fn durations_read_in_the_one_shape_every_view_uses() {
        for (ms, text) in [
            (0, "0ms"),
            (400, "400ms"),
            (999, "999ms"),
            (1_000, "1.0s"),
            (3_000, "3.0s"),
            (4_200, "4.2s"),
            (10_000, "10s"),
            (38_900, "38s"),
            (60_000, "1m00s"),
            (62_000, "1m02s"),
            (3_599_999, "59m59s"),
            (3_600_000, "1h00m"),
            (7_500_000, "2h05m"),
        ] {
            assert_eq!(super::duration(ms), text, "{ms} ms");
        }
    }
}
