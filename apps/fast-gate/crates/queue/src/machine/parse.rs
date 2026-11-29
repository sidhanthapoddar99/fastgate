//! Pure parsers for the kernel files the machine probe reads. Each returns `None` for text it does
//! not understand, and the caller turns that into an error naming the file.

/// A field of `/proc/meminfo`, such as `MemAvailable`, in bytes.
pub fn meminfo(text: &str, field: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix(field)?.strip_prefix(':')?;
        let mut words = rest.split_whitespace();
        let kib: u64 = words.next()?.parse().ok()?;
        match words.next() {
            Some("kB") => kib.checked_mul(1024),
            _ => None,
        }
    })
}

/// The one-minute load average, the first field of `/proc/loadavg`.
pub fn load1(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// `avg10` of the `some` or `full` line of a pressure file, as a percentage.
pub fn pressure_avg10(text: &str, line: &str) -> Option<f64> {
    text.lines().find_map(|l| {
        let rest = l.strip_prefix(line)?.strip_prefix(' ')?;
        rest.split_whitespace()
            .find_map(|w| w.strip_prefix("avg10="))?
            .parse()
            .ok()
    })
}

/// The cgroup v2 path in `/proc/<pid>/cgroup`: the `0::` line.
pub fn cgroup_path(text: &str) -> Option<&str> {
    text.lines().find_map(|l| l.strip_prefix("0::"))
}

/// A cgroup memory limit file such as `memory.max`: a byte count, or `None` for `max`.
pub fn limit(text: &str) -> Option<Option<u64>> {
    match text.trim() {
        "max" => Some(None),
        n => n.parse().ok().map(Some),
    }
}

/// A plain byte count, such as `memory.current` or `memory.peak`.
pub fn count(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// `usage_usec` from a cgroup's `cpu.stat`, in microseconds.
pub fn cpu_usage_usec(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix("usage_usec "))?
        .trim()
        .parse()
        .ok()
}

/// A process's start time from `/proc/<pid>/stat`, in clock ticks since boot: field 22, counted
/// after the command name, which is in parentheses and may itself hold spaces and parentheses.
pub fn start_time(stat: &str) -> Option<u64> {
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_fields_are_bytes() {
        let text = "MemTotal:       129219904 kB\nMemAvailable:   72807060 kB\n";
        assert_eq!(meminfo(text, "MemTotal"), Some(129_219_904 * 1024));
        assert_eq!(meminfo(text, "MemAvailable"), Some(72_807_060 * 1024));
        assert_eq!(meminfo(text, "MemFree"), None);
        assert_eq!(meminfo("MemTotal: 5 MB\n", "MemTotal"), None);
    }

    #[test]
    fn pressure_and_load_read_their_first_numbers() {
        let psi = "some avg10=1.50 avg60=0.00 avg300=0.18 total=3892168120\n\
                   full avg10=12.25 avg60=0.00 avg300=0.00 total=0\n";
        assert_eq!(pressure_avg10(psi, "some"), Some(1.5));
        assert_eq!(pressure_avg10(psi, "full"), Some(12.25));
        assert_eq!(load1("3.21 2.00 1.00 2/1234 99"), Some(3.21));
        assert_eq!(load1(""), None);
    }

    #[test]
    fn cgroup_files_read() {
        assert_eq!(
            cgroup_path("0::/user.slice/app.slice/x.scope\n"),
            Some("/user.slice/app.slice/x.scope")
        );
        assert_eq!(limit("max\n"), Some(None));
        assert_eq!(limit("8589934592\n"), Some(Some(8 << 30)));
        assert_eq!(limit("lots"), None);
        assert_eq!(
            cpu_usage_usec("usage_usec 1234\nuser_usec 1000\n"),
            Some(1234)
        );
    }

    #[test]
    fn a_start_time_survives_spaces_and_parentheses_in_the_name() {
        let stat = "4242 (a) b (c) S 1 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 \
                    1000 100";
        assert_eq!(start_time(stat), Some(987_654));
        assert_eq!(start_time("garbage"), None);
    }
}
