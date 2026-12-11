//! Processes read from `/proc`, so the backend's rules run on Linux over real processes. A zombie
//! is readable here, as an exited process; Linux has no physical footprint, so the footprint is the
//! resident set.

use super::{Proc, ProcSource, Read};
use fastgate_base::proc;
use fastgate_base::process::{Birth, BootToken, Identity};

/// The `/proc` reader.
#[derive(Debug, Clone, Copy, Default)]
pub struct Procfs;

impl Procfs {
    fn pids(&self, keep: impl Fn(&proc::Stat<'_>) -> bool) -> Result<Vec<u32>, String> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir("/proc").map_err(|e| format!("/proc: {e}"))? {
            let entry = entry.map_err(|e| format!("/proc: {e}"))?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(proc::stat_path(pid)) else {
                continue;
            };
            if proc::Stat::parse(&text).is_some_and(|stat| keep(&stat)) {
                out.push(pid);
            }
        }
        Ok(out)
    }
}

impl ProcSource for Procfs {
    fn read(&self, pid: u32) -> Read {
        let path = proc::stat_path(pid);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if proc::vanished(&e) => return Read::Gone,
            Err(e) => return Read::Unread(format!("{}: {e}", path.display())),
        };
        let boot = match fastgate_base::process::boot_id() {
            Ok(boot) => BootToken::new(boot),
            Err(e) => return Read::Unread(format!("the boot ID: {e}")),
        };
        let parse = || {
            let stat = proc::Stat::parse(&text)?;
            if matches!(stat.state()?, "Z" | "X") && stat.threads::<u32>()? <= 1 {
                return Some(Read::Exited);
            }
            Some(Read::Live(Proc {
                identity: Identity {
                    pid,
                    birth: Birth::LinuxTicks {
                        ticks: stat.start_time()?,
                        boot,
                    },
                },
                parent: stat.parent()?,
                group: stat.group()?,
                session: stat.session()?,
            }))
        };
        parse().unwrap_or_else(|| Read::Unread(format!("{}: malformed", path.display())))
    }

    fn children(&self, parent: u32) -> Result<Vec<u32>, String> {
        self.pids(|stat| stat.parent() == Some(parent))
    }

    fn group(&self, group: u32) -> Result<Vec<u32>, String> {
        self.pids(|stat| stat.group() == Some(group))
    }

    fn all(&self) -> Result<Vec<u32>, String> {
        self.pids(|_| true)
    }

    fn footprint(&self, pid: u32) -> Result<u64, String> {
        let path = format!("/proc/{pid}/statm");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        let pages: u64 = text
            .split_whitespace()
            .nth(1)
            .and_then(|field| field.parse().ok())
            .ok_or_else(|| format!("{path}: malformed"))?;
        Ok(pages.saturating_mul(rustix::param::page_size() as u64))
    }
}
