//! Numbers as people read them. A value that is not known prints as [`UNKNOWN`], never as 0.

/// What a value that could not be read shows.
pub const UNKNOWN: &str = "unknown";

/// A byte count in the largest binary unit that keeps it at or above 1.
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

/// A duration such as `850ms`, `4.2s`, `1m02s` or `2h05m`.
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

/// How long ago, from two times in milliseconds.
pub fn ago(then_ms: u64, now_ms: u64) -> String {
    let ms = now_ms.saturating_sub(then_ms);
    if ms < 1_000 {
        "just now".into()
    } else {
        format!("{} ago", duration(ms - ms % 1_000))
    }
}

/// Threads, such as `3.4`.
pub fn threads(t: f64) -> String {
    format!("{t:.1}")
}

/// A value when it is known, else [`UNKNOWN`].
pub fn known<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| UNKNOWN.to_owned(), show)
}

/// A share in percent, `None` when the whole is zero.
pub fn pct(part: f64, whole: f64) -> Option<f64> {
    (whole > 0.0).then(|| part / whole * 100.0)
}

/// The change from `before` to `now`, such as `+12%`.
pub fn change(now: u64, before: u64) -> String {
    if before == 0 {
        return "new".into();
    }
    format!(
        "{:+.0}%",
        (now as f64 - before as f64) / before as f64 * 100.0
    )
}

/// A count with its noun, such as `1 run` or `3 runs`.
pub fn count(n: impl Into<u64>, noun: &str) -> String {
    let n = n.into();
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// A worktree by its folder's name, which tells a project's worktrees apart.
pub fn folder(path: &std::path::Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned()
}

/// `text` cut to `width` characters, with an ellipsis when cut.
pub fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_durations_read_as_people_say_them() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(3 << 29), "1.5 GiB");
        assert_eq!(duration(850), "850ms");
        assert_eq!(duration(4_200), "4.2s");
        assert_eq!(duration(62_000), "1m02s");
        assert_eq!(duration(7_500_000), "2h05m");
        assert_eq!(change(110, 100), "+10%");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(count(1u32, "run"), "1 run");
        assert_eq!(count(3u32, "run"), "3 runs");
    }

    #[test]
    fn an_unknown_value_never_reads_as_zero() {
        assert_eq!(known(None::<u64>, bytes), UNKNOWN);
        assert_eq!(known(Some(0u64), bytes), "0 B");
        assert_eq!(pct(1.0, 0.0), None);
    }
}
