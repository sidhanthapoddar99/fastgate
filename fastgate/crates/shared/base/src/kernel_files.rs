//! Pure parsers for the kernel's text files: `/proc/meminfo`, `/proc/loadavg`, `/proc/stat`, the
//! pressure files and the cgroup files. Callers that name the parse error use the fallible
//! count readers directly. The others take `None` for unreadable input.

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

/// The machine's CPU time from the `cpu` line of `/proc/stat`, in clock ticks: the busy part,
/// the whole, and the number of CPUs (`cpuN` lines). Busy is user, nice, system, irq, softirq and
/// steal; idle and iowait are not busy. Guest time is already inside user and nice.
pub fn cpu_stat(text: &str) -> Option<CpuTicks> {
    cpu_stat_on(text, &[])
}

/// Sum only the named online CPUs. An empty list means the whole machine.
/// The kernel can leave gaps in the numbering when a CPU goes offline.
pub fn cpu_stat_on(text: &str, allowed: &[u32]) -> Option<CpuTicks> {
    let mut lines = text.lines();
    let first = lines.next()?.strip_prefix("cpu ")?;
    let mut ticks = CpuTicks {
        busy: 0,
        total: 0,
        cpus: 0,
    };
    if allowed.is_empty() {
        ticks.add(first)?;
    }
    for line in lines.map_while(|line| line.strip_prefix("cpu")) {
        let (number, fields) = line.split_once(char::is_whitespace)?;
        if allowed.is_empty() {
            ticks.cpus += 1;
        } else if allowed.binary_search(&number.parse().ok()?).is_ok() {
            ticks.cpus += 1;
            ticks.add(fields)?;
        }
    }
    (ticks.cpus > 0 && (allowed.is_empty() || ticks.cpus as usize == allowed.len()))
        .then_some(ticks)
}

impl CpuTicks {
    fn add(&mut self, fields: &str) -> Option<()> {
        let mut fields = fields.split_whitespace();
        for i in 0..8 {
            let ticks: u64 = fields.next()?.parse().ok()?;
            self.total += ticks;
            if !matches!(i, 3 | 4) {
                self.busy += ticks;
            }
        }
        Some(())
    }
}

/// The threads that run or wait for a CPU at this moment, from `/proc/stat`.
pub fn running_threads(text: &str) -> Option<u32> {
    text.lines()
        .find_map(|line| line.strip_prefix("procs_running "))?
        .trim()
        .parse()
        .ok()
}

/// CPU time from `/proc/stat`, in clock ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CpuTicks {
    pub busy: u64,
    pub total: u64,
    pub cpus: u32,
}

/// `avg10` of the `some` or `full` line of a pressure file, as a percentage.
pub fn pressure_avg10(text: &str, line: &str) -> Option<f64> {
    text.lines().find_map(|l| {
        let rest = l.strip_prefix(line)?.strip_prefix(' ')?;
        rest.split_whitespace()
            .find_map(|w| w.strip_prefix("avg10="))?
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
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
    parse_count(text).ok()
}

/// A counter with the integer parser's diagnostic for an invalid value.
pub fn parse_count(text: &str) -> Result<u64, String> {
    text.trim().parse::<u64>().map_err(|e| e.to_string())
}

/// `usage_usec` from a cgroup's `cpu.stat`, in microseconds.
pub fn cpu_usage_usec(text: &str) -> Option<u64> {
    parse_cpu_usage_usec(text).ok()
}

/// Distinguish a missing CPU counter from a malformed one.
pub fn parse_cpu_usage_usec(text: &str) -> Result<u64, String> {
    let value = field(text, "usage_usec").ok_or_else(|| "no `usage_usec` line".to_owned())?;
    parse_count(value)
}

/// A `<name> <value>` field of a flat keyed file such as `memory.stat`.
pub fn keyed(text: &str, name: &str) -> Option<u64> {
    count(field(text, name)?)
}

/// Inactive file pages that do not need to be written before reclaim.
pub fn clean_inactive(stats: &str, eligible: u64) -> Option<u64> {
    let dirty = keyed(stats, "file_dirty")?.saturating_add(keyed(stats, "file_writeback")?);
    let inactive = keyed(stats, "inactive_file")?;
    Some(inactive.min(eligible).saturating_sub(dirty))
}

fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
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
    fn keyed_and_count_read_their_number() {
        assert_eq!(keyed("oom 1\noom_kill 3\n", "oom_kill"), Some(3));
        assert_eq!(keyed("oom_kill_x 1\n", "oom_kill"), None);
        assert_eq!(count("42\n"), Some(42));
        assert_eq!(
            parse_cpu_usage_usec("user_usec 1\n").unwrap_err(),
            "no `usage_usec` line"
        );
        assert_eq!(parse_cpu_usage_usec("usage_usec bad\n"), parse_count("bad"));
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
    fn allowed_cores_count_only_the_named_rows_of_proc_stat() {
        let stat = "cpu  30 0 0 70 0 0 0 0\ncpu0 30 0 0 0 0 0 0 0\n\
                    cpu2 0 0 0 25 0 0 0 0\ncpu9 0 0 0 45 0 0 0 0\n";
        let ticks = cpu_stat_on(stat, &[2, 9]).unwrap();
        assert_eq!((ticks.busy, ticks.total, ticks.cpus), (0, 70, 2));
        assert!(cpu_stat_on(stat, &[1, 2]).is_none());
    }

    #[test]
    fn proc_stat_gives_busy_and_whole_ticks_and_the_cpus() {
        let text = "cpu  10 1 5 100 4 2 3 0 7 0\ncpu0 5 0 2 50 2 1 1 0 0 0\ncpu1 5 1 3 50 2 1 2 0 0 0\nintr 1\n";
        let t = cpu_stat(text).expect("parsed");
        assert_eq!(
            t,
            CpuTicks {
                busy: 21,
                total: 125,
                cpus: 2
            }
        );
        assert_eq!(cpu_stat("cpu  1 2 3\n"), None, "too few fields");
        assert_eq!(cpu_stat("intr 1\n"), None);
        assert_eq!(running_threads("cpu  1\nprocs_running 7\n"), Some(7));
        assert_eq!(running_threads("procs_running\n"), None);
    }
}
