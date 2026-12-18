//! Optional evidence of a command waiting on a Linux file lock. A snapshot says
//! nothing about how long it waited or whether the lock is still held.
use super::Session;
use serde_json::Value;
use std::time::Duration;

pub const INTERVAL: Duration = Duration::from_secs(3);

pub struct Probe {
    #[cfg(target_os = "linux")]
    worker: (u32, u64),
    #[cfg(target_os = "linux")]
    previous: std::cell::Cell<Option<u64>>,
    found: std::cell::OnceCell<Value>,
}

impl Probe {
    pub fn into_report(self) -> Option<Value> {
        self.found.into_inner()
    }

    #[cfg(target_os = "linux")]
    pub fn new(session: &Session, pid: u32, tick: u64) -> Option<Self> {
        session.capture_root()?;
        Some(Self {
            worker: (pid, tick),
            previous: Default::default(),
            found: Default::default(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new(_: &Session, _: u32, _: u64) -> Option<Self> {
        None
    }
}

#[cfg(not(target_os = "linux"))]
pub fn sample<'a>(_: &Session, _: impl Iterator<Item = (&'a str, &'a Probe)>) {}

#[cfg(target_os = "linux")]
pub use observe::sample;

#[cfg(target_os = "linux")]
mod observe {
    use super::{Probe, Session};
    use crate::isolation::systemd::cgroup;
    use fastgate_base::{bounded_io, kernel_files, process::linux};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};
    const LOCKS: &str = "/proc/locks";

    fn idle(before: u64, after: u64) -> bool {
        after.checked_sub(before).is_some_and(|used| used < 300_000)
    }

    impl Probe {
        fn sample(&self, root: &Path) -> Option<(PathBuf, bool)> {
            let (pid, birth) = self.worker;
            let group = cgroup::of_process(pid).ok()?;
            let dir = group.parent()?;
            if dir.parent()? != root
                || dir.extension()? != "slice"
                || group.extension()? != "scope"
                || linux::start_ticks(pid) != Some(birth)
            {
                return None;
            }
            if self.found.get().is_some() {
                return Some((dir.to_owned(), false));
            }
            let cpu = bounded_io::text(&dir.join("cpu.stat"))
                .ok()
                .and_then(|text| kernel_files::cpu_usage_usec(&text));
            let before = self.previous.replace(cpu);
            let quiet = before.zip(cpu).is_some_and(|(a, b)| idle(a, b));
            Some((dir.to_owned(), quiet))
        }
    }

    /// Only a process belonging to exactly one of the active workers counts.
    fn owner(group: &Path, roots: &[&Path]) -> Option<usize> {
        let mut matches = roots
            .iter()
            .enumerate()
            .filter(|(_, dir)| group.starts_with(dir));
        let (i, _) = matches.next()?;
        matches.next().is_none().then_some(i)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Pair<'a> {
        waiter: u32,
        holder: u32,
        file: &'a str,
    }

    fn pairs(input: &str) -> impl Iterator<Item = Pair<'_>> {
        let mut held = None;
        input.lines().filter_map(move |line| {
            let last = held.take();
            let (id, body) = line.split_once(':')?;
            let id: u64 = id.parse().ok()?;
            let waiter = body.strip_prefix(" -> ");
            let mut fields = waiter.unwrap_or(body).split_ascii_whitespace();
            let kind = fields.next()?;
            if !matches!(kind, "FLOCK" | "POSIX")
                || fields.next()? != "ADVISORY"
                || !matches!(fields.next()?, "READ" | "WRITE")
            {
                return None;
            }
            let pid: u32 = fields.next()?.parse().ok()?;
            let file = fields.next()?;
            let mut parts = file.split(':');
            u32::from_str_radix(parts.next()?, 16).ok()?;
            u32::from_str_radix(parts.next()?, 16).ok()?;
            parts.next()?.parse::<u64>().ok()?;
            if pid == 0 || parts.next().is_some() || fields.count() != 2 {
                return None;
            }
            let key = (id, kind, file);
            if waiter.is_none() {
                held = Some((key, pid));
                return None;
            }
            let (other, holder) = last?;
            held = last;
            (other == key && holder != pid).then_some(Pair {
                waiter: pid,
                holder,
                file,
            })
        })
    }

    pub fn sample<'a>(session: &Session, active: impl Iterator<Item = (&'a str, &'a Probe)>) {
        let Some(root) = session.capture_root() else {
            return;
        };
        // A diagnosis is optional and must never hold up dispatch on a slow procfs.
        bounded_io::within(Some(Instant::now() + Duration::from_millis(15)), || {
            let jobs: Vec<_> = active
                .filter_map(|(name, probe)| {
                    let (dir, quiet) = probe.sample(root)?;
                    Some((name, dir, quiet, probe))
                })
                .collect();
            if !jobs.iter().any(|(_, _, quiet, _)| *quiet) {
                return;
            }
            confirm(&jobs);
        });
    }

    /// Pin candidate processes before reading the table again. A holder named by
    /// the kernel can already have exited after passing its descriptor to a child.
    fn confirm(jobs: &[(&str, PathBuf, bool, &Probe)]) {
        let roots: Vec<_> = jobs.iter().map(|(_, dir, _, _)| dir.as_path()).collect();
        let Ok(table) = bounded_io::text(Path::new(LOCKS)) else {
            return;
        };
        let pending: Vec<_> = pairs(&table)
            .take(64)
            .filter_map(|pair| {
                let waiter = member(pair.waiter, &roots)?;
                if !jobs[waiter.index].2 {
                    return None;
                }
                Some((pair, waiter, member(pair.holder, &roots)))
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        let Ok(check) = bounded_io::text(Path::new(LOCKS)) else {
            return;
        };
        let confirmed: Vec<_> = pairs(&check).take(64).collect();
        for (pair, waiter, holder) in pending {
            let probe = jobs[waiter.index].3;
            if !confirmed.contains(&pair) || !waiter.current() {
                continue;
            }
            let target = holder.filter(Member::current).map(|m| jobs[m.index].0);
            probe.found.get_or_init(|| {
                json!({
                    "waiter_pid": pair.waiter, "holder_pid": pair.holder,
                    "holder_target": target, "device_inode": pair.file,
                })
            });
        }
    }

    struct Member {
        index: usize,
        pin: std::os::fd::OwnedFd,
    }

    impl Member {
        fn current(&self) -> bool {
            linux::exited_within(&self.pin, Duration::ZERO) == Ok(false)
        }
    }

    fn member(pid: u32, roots: &[&Path]) -> Option<Member> {
        let pin = linux::pin(pid).ok()?;
        let index = owner(&cgroup::of_process(pid).ok()?, roots)?;
        Some(Member { index, pin })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn observed_file_lock_needs_a_direct_waiter_on_the_same_lock() {
            let input = "1: FLOCK ADVISORY WRITE 77 08:02:12 0 EOF\n\
                     1: -> FLOCK ADVISORY WRITE 84 08:02:12 0 EOF\n\
                     1: -> FLOCK ADVISORY WRITE 85 08:02:12 0 EOF\n\
                     1:  -> FLOCK ADVISORY WRITE 86 08:02:13 0 EOF\n\
                     2: POSIX ADVISORY WRITE 33 00:af:39 0 EOF\n\
                     2: -> POSIX ADVISORY READ 34 00:af:39 0 EOF\n\
                     3: -> POSIX ADVISORY WRITE 35 00:af:39 0 EOF\n\
                     4: OFDLCK ADVISORY WRITE -1 08:02:13 0 EOF\n\
                     4: -> OFDLCK ADVISORY WRITE -1 08:02:13 0 EOF";
            assert_eq!(
                pairs(input).collect::<Vec<_>>(),
                [
                    Pair {
                        waiter: 84,
                        holder: 77,
                        file: "08:02:12"
                    },
                    Pair {
                        waiter: 85,
                        holder: 77,
                        file: "08:02:12"
                    },
                    Pair {
                        waiter: 34,
                        holder: 33,
                        file: "00:af:39"
                    },
                ]
            );
        }

        #[test]
        fn observed_file_lock_rejects_uncertain_membership_and_idle_counter_resets() {
            let dir = Path::new("/run/a.slice");
            let member = Path::new("/run/a.slice/t.scope");
            assert!(matches!(owner(member, &[dir]), Some(0)));
            assert_eq!(owner(member, &[dir, dir]), None);
            assert_eq!(owner(Path::new("/run/a.slice2/t.scope"), &[dir]), None);
            assert!(idle(123, 300_122));
            assert!(!idle(123, 300_123));
            assert!(!idle(123, 122));
        }
    }
}
