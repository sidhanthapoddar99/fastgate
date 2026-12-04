//! Shared acceptance rules for passes credited by a landing.

use fastgate_tree::{Lane, PassRecord};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const LANDING_PASS_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The recorded lane and the live validation must both meet the landing floor.
pub fn landing_lane(lane: &Lane) -> Result<(), &'static str> {
    match lane {
        Lane::StrictCertified | Lane::StrictRaw => Ok(()),
        Lane::Operational(reasons) if reasons.iter().all(allowed) => Ok(()),
        Lane::Operational(_) => {
            Err("the pass has an operational reason outside the landing allowlist")
        }
    }
}

fn allowed(reason: &str) -> bool {
    matches!(
        reason,
        "no read lease"
            | "no portability certificate"
            | "host pseudo-file is re-read by content"
            | fastgate_walk::NO_KERNEL_NAME
    )
}

/// Future dates, expired passes and incompatible operational lanes all require fresh work.
pub fn landing_pass(record: &PassRecord, lane: &Lane) -> Result<(), &'static str> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the landing clock could not be read")?;
    if now
        .checked_sub(Duration::from_millis(record.finished_ms))
        .is_none_or(|age| age >= LANDING_PASS_AGE)
    {
        return Err("the pass is outside the landing age limit");
    }
    landing_lane(lane)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_refuses_external_age_and_unknown_operational_reasons() {
        let accepted = Lane::operational("no read lease").unwrap();
        assert!(landing_lane(&accepted).is_ok());
        for reason in [
            "external file accepted by age",
            "validation file system is operational-only",
            "new unreviewed rule",
        ] {
            assert!(
                landing_lane(&accepted.clone().weaken(reason).unwrap()).is_err(),
                "{reason}"
            );
        }
    }
}
