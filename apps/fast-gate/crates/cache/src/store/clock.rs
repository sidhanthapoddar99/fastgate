use crate::{Unkeyable, key::feed};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::time::{Duration, SystemTime};

/// A project's declaration that only traced inputs, bound machine facts and the live clock
/// can affect its result. The clock's result may be reused for a finite interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativePolicy {
    ttl: Duration,
}

impl NativePolicy {
    pub fn deterministic_apart_from_traced_inputs(ttl: Duration) -> Option<Self> {
        (!ttl.is_zero()).then_some(Self { ttl })
    }

    pub(crate) fn key(self, hash: &mut Sha256) {
        feed(
            hash,
            b"native assumptions",
            b"deterministic except traced inputs and clock v1",
        );
        feed(
            hash,
            b"clock TTL seconds",
            &self.ttl.as_secs().to_le_bytes(),
        );
        feed(
            hash,
            b"clock TTL nanoseconds",
            &self.ttl.subsec_nanos().to_le_bytes(),
        );
    }

    pub(crate) fn read_at_launch(self) -> Result<LaunchClock, Unkeyable> {
        Ok(LaunchClock {
            ttl: self.ttl,
            wall: SystemTime::now(),
            boot: boot_id()?.to_owned(),
            elapsed: boottime()?,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LaunchClock {
    ttl: Duration,
    wall: SystemTime,
    boot: String,
    elapsed: Duration,
}

impl LaunchClock {
    pub(crate) fn accepts(&self, policy: NativePolicy) -> bool {
        self.ttl == policy.ttl
    }

    pub(crate) fn is_fresh(&self, wall: SystemTime) -> bool {
        boot_id()
            .is_ok_and(|boot| boottime().is_ok_and(|elapsed| self.is_fresh_at(wall, boot, elapsed)))
    }

    fn is_fresh_at(&self, wall: SystemTime, boot: &str, elapsed: Duration) -> bool {
        self.boot == boot
            && wall
                .duration_since(self.wall)
                .is_ok_and(|age| age < self.ttl)
            && elapsed
                .checked_sub(self.elapsed)
                .is_some_and(|age| age < self.ttl)
    }
}

fn boot_id() -> Result<&'static str, Unkeyable> {
    fast_gate_queue::store::boot_id()
        .map_err(|_| Unkeyable("the clock fact could not identify this boot".into()))
}

fn boottime() -> Result<Duration, Unkeyable> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    let seconds = u64::try_from(time.tv_sec)
        .map_err(|_| Unkeyable("the elapsed boot time is invalid".into()))?;
    Ok(Duration::new(seconds, time.tv_nsec as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_age_expires_at_the_limit_even_when_wall_clock_moves_back() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let elapsed = Duration::from_secs(20);
        let ttl = Duration::from_secs(1);
        let clock = LaunchClock {
            ttl,
            wall: start,
            boot: "boot".into(),
            elapsed,
        };
        assert!(clock.is_fresh_at(start, "boot", elapsed));
        assert!(!clock.is_fresh_at(start + ttl, "boot", elapsed));
        assert!(!clock.is_fresh_at(start, "boot", elapsed + ttl));
        assert!(!clock.is_fresh_at(start, "another boot", elapsed));
        assert!(!clock.is_fresh_at(start - ttl, "boot", elapsed));
        assert!(!clock.is_fresh_at(start, "boot", elapsed - ttl));
    }
}
