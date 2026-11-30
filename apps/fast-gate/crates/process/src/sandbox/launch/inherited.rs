use rustix::{
    fs::Mode,
    process::{self, Resource},
};
use serde::{Deserialize, Serialize};
use std::{fs, io};

const LIMITS: [Resource; 16] = [
    Resource::Cpu,
    Resource::Fsize,
    Resource::Data,
    Resource::Stack,
    Resource::Core,
    Resource::Rss,
    Resource::Nproc,
    Resource::Nofile,
    Resource::Memlock,
    Resource::As,
    Resource::Locks,
    Resource::Sigpending,
    Resource::Msgqueue,
    Resource::Nice,
    Resource::Rtprio,
    Resource::Rttime,
];

/// Inherited properties of the ordinary spawn from this coordinator.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Inherited {
    ids: [[u32; 4]; 2],
    umask: u32,
    personality: u32,
    limits: [(Option<u64>, Option<u64>); LIMITS.len()],
    signals: [u64; 2],
}

impl Inherited {
    pub(super) fn capture() -> io::Result<Self> {
        Self::read(rustix::thread::gettid())
    }

    pub(super) fn capture_for(owner: process::Pid) -> io::Result<Self> {
        let security =
            fs::read_to_string(format!("/proc/{}/attr/current", owner.as_raw_nonzero()))?;
        if security.trim() != "unconfined" {
            return Err(changed("the ordinary nonprivileged exec profile"));
        }
        Self::read(owner)
    }

    fn read(owner: process::Pid) -> io::Result<Self> {
        let status = fs::read_to_string(format!("/proc/{}/status", owner.as_raw_nonzero()))?;
        let field = |prefix: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .ok_or_else(|| changed("process status"))
        };
        let value = |prefix: &str, base: u32| {
            u64::from_str_radix(field(prefix)?.trim(), base).map_err(|_| changed("process status"))
        };
        let ids = |prefix| {
            let values = field(prefix)?
                .split_ascii_whitespace()
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| changed("process identity"))?;
            <[u32; 4]>::try_from(values).map_err(|_| changed("process identity"))
        };
        let umask = u32::try_from(value("Umask:", 8)?)
            .ok()
            .filter(|&mask| mask <= 0o777)
            .ok_or_else(|| changed("umask"))?;
        if value("SigPnd:", 16)? != 0 || value("ShdPnd:", 16)? != 0 {
            return Err(changed("pending signals"));
        }
        let personality =
            fs::read_to_string(format!("/proc/{}/personality", owner.as_raw_nonzero()))?;
        let personality =
            u32::from_str_radix(personality.trim(), 16).map_err(|_| changed("personality"))?;
        let ids = [ids("Uid:")?, ids("Gid:")?];
        if ids.iter().any(|ids| ids.iter().any(|id| *id != ids[0])) {
            return Err(changed("stable numeric credentials"));
        }
        Ok(Self {
            ids,
            umask,
            personality,
            limits: LIMITS.map(|resource| {
                let limit = process::getrlimit(resource);
                (limit.current, limit.maximum)
            }),
            // Rust resets SIGPIPE in both exec paths. Caught handlers reset at exec.
            signals: [value("SigBlk:", 16)?, value("SigIgn:", 16)? & !(1 << 12)],
        })
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        let actual = Self::capture()?;
        if actual.ids != self.ids {
            return Err(changed("UID or GID"));
        }
        if actual.personality != self.personality {
            return Err(changed("personality"));
        }
        if actual.limits != self.limits {
            return Err(changed("resource limits"));
        }
        if actual.signals != self.signals {
            return Err(changed("signal mask or ignored dispositions"));
        }
        Ok(())
    }

    pub(super) fn apply_umask(&self) {
        process::umask(Mode::from_raw_mode(self.umask));
    }
}

fn changed(property: &str) -> io::Error {
    io::Error::other(format!(
        "the protected command could not preserve {property}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_applies_the_ordinary_umask() {
        const CHILD: &str = "FG_TEST_INHERITED_UMASK";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "sandbox::launch::inherited::tests::the_helper_applies_the_ordinary_umask",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let mut facts = Inherited::capture().unwrap();
        facts.umask = 0o027;
        facts.apply_umask();
        assert_eq!(Inherited::capture().unwrap().umask, 0o027);
    }

    #[test]
    fn different_user_or_group_is_refused() {
        let mut facts = Inherited::capture().unwrap();
        facts.ids[0][1] ^= 1;
        assert!(
            facts
                .verify()
                .unwrap_err()
                .to_string()
                .contains("UID or GID")
        );
    }

    #[test]
    fn different_personality_is_refused() {
        let mut facts = Inherited::capture().unwrap();
        facts.personality ^= 1;
        assert!(
            facts
                .verify()
                .unwrap_err()
                .to_string()
                .contains("personality")
        );
    }

    #[test]
    fn different_limits_are_refused() {
        let mut facts = Inherited::capture().unwrap();
        facts.limits[0].0 = Some(facts.limits[0].0.unwrap_or(0) ^ 1);
        assert!(
            facts
                .verify()
                .unwrap_err()
                .to_string()
                .contains("resource limits")
        );
    }

    #[test]
    fn different_signal_mask_or_disposition_is_refused() {
        let facts = Inherited::capture().unwrap();
        for index in [0, 1] {
            let mut different = facts.clone();
            different.signals[index] ^= 1;
            assert!(
                different
                    .verify()
                    .unwrap_err()
                    .to_string()
                    .contains("signal")
            );
        }
    }
}
