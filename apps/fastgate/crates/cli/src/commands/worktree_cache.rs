//! Hedge shared evidence at the point where the caller has a validated pass.

use fastgate_cache::ordinary::SampleRate;
use fastgate_reuse::{Hit, ProducerCheckout};
use fastgate_tree::Digest;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug)]
pub(super) struct Recipe {
    pub weak: Digest,
    pub cross_key: Option<Digest>,
    pub elevated: bool,
    pub strong: Digest,
    pub producer: Option<Digest>,
    pub counts: (u64, u64),
    pub generation: u64,
    pub finished_ms: u64,
    pub duration_ms: u64,
    pub landing_calibrated: bool,
}

impl Recipe {
    pub fn of(hit: &Hit) -> Self {
        let cross_key =
            (hit.producer_checkout == ProducerCheckout::Other).then_some(hit.record.key);
        Self {
            weak: hit.record.weak,
            cross_key,
            elevated: hit.needs_cross_hedge,
            strong: hit.record.key,
            producer: hit.record.producer_checkout,
            counts: (hit.record.counts.passed, hit.record.counts.skipped),
            generation: hit.generation,
            finished_ms: hit.record.finished_ms,
            duration_ms: hit.record.finished_ms.saturating_sub(hit.record.started_ms),
            landing_calibrated: hit.landing_calibrated,
        }
    }

    pub fn sampled(self) -> Sampled {
        Sampled {
            weak: self.weak.0,
            cross_key: self.cross_key.map(|key| key.0),
            counts: self.counts,
            strong: self.strong.0,
            generation: self.generation,
        }
    }

    pub fn landing_floor(self, requested: SampleRate) -> SampleRate {
        let floor = if self.elevated || !self.landing_calibrated {
            500
        } else if self.duration_ms < 15_000 {
            200
        } else {
            100
        };
        requested.at_least(SampleRate::from_basis_points(floor).expect("known landing sample rate"))
    }

    pub fn draw(self, rate: SampleRate) -> std::io::Result<Draw> {
        let selected = draw(rate, self.elevated)?;
        Ok(Draw {
            selected,
            strong: self.strong.0,
            producer: self.producer.map(|digest| digest.0),
            elevated: self.elevated,
            generation: self.generation,
        })
    }

    pub fn reuse_draw(self, previous: Draw) -> Option<bool> {
        (previous.generation == self.generation
            && previous.strong == self.strong.0
            && previous.producer == self.producer.map(|digest| digest.0)
            && previous.elevated == self.elevated)
            .then_some(previous.selected)
    }
}

/// A gate transfers a draw only while it describes the same accepted pass and hedge policy.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draw {
    pub selected: bool,
    strong: [u8; 32],
    producer: Option<[u8; 32]>,
    elevated: bool,
    generation: u64,
}

/// The recipe admitted for a sample, and the exact foreign pass when its origin was verified.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sampled {
    pub weak: [u8; 32],
    pub strong: [u8; 32],
    pub cross_key: Option<[u8; 32]>,
    pub counts: (u64, u64),
    pub generation: u64,
}

impl Sampled {
    pub(super) fn matches(self, weak: Digest, generation: u64) -> bool {
        self.weak == weak.0 && self.generation == generation
    }
}

fn draw(rate: SampleRate, elevated: bool) -> std::io::Result<bool> {
    let fixture = rate.is_disabled() && fastgate_queue::Store::uses_private_fixture();
    hedge_rate(rate, elevated, fixture).sample()
}

fn hedge_rate(rate: SampleRate, elevated: bool, fixture: bool) -> SampleRate {
    if elevated && !fixture {
        rate.at_least(SampleRate::from_basis_points(500).expect("5% is a valid sample rate"))
    } else {
        rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncalibrated_cross_checkout_passes_have_a_five_percent_floor() {
        let normal = SampleRate::DEFAULT;
        let five = SampleRate::from_basis_points(500).unwrap();
        let all = SampleRate::from_basis_points(10_000).unwrap();
        assert_eq!(hedge_rate(normal, true, false), five);
        assert_eq!(hedge_rate(normal, false, false), normal);
        assert_eq!(hedge_rate(all, true, false), all);
        let disabled = SampleRate::from_basis_points(0).unwrap();
        assert_eq!(hedge_rate(disabled, true, false), five);
        assert_eq!(hedge_rate(disabled, true, true), disabled);
    }

    #[test]
    fn a_gate_draw_is_valid_only_for_the_same_pass_producer_and_hedge_policy() {
        let local = Recipe {
            weak: Digest::of(b"recipe"),
            strong: Digest::of(b"pass"),
            producer: Some(Digest::of(b"checkout-a")),
            cross_key: None,
            elevated: false,
            counts: (1, 0),
            generation: 0,
            finished_ms: 123,
            duration_ms: 12,
            landing_calibrated: false,
        };
        let draw = local
            .draw(SampleRate::from_basis_points(0).unwrap())
            .unwrap();
        let foreign = Recipe {
            producer: Some(Digest::of(b"checkout-b")),
            cross_key: Some(local.strong),
            elevated: true,
            ..local
        };
        assert_eq!(local.reuse_draw(draw), Some(false));
        assert_eq!(foreign.reuse_draw(draw), None);
        assert_eq!(
            Recipe {
                elevated: true,
                ..local
            }
            .reuse_draw(draw),
            None
        );
        assert_eq!(
            Recipe {
                generation: 1,
                ..local
            }
            .reuse_draw(draw),
            None
        );
        assert_eq!(
            Recipe {
                strong: Digest::of(b"new pass"),
                ..local
            }
            .reuse_draw(draw),
            None
        );
    }

    #[test]
    fn a_sample_from_the_old_store_generation_cannot_train_after_reset() {
        let weak = Digest::of(b"recipe");
        let sampled = Sampled {
            weak: weak.0,
            cross_key: Some(Digest::of(b"pass").0),
            strong: Digest::of(b"pass").0,
            counts: (1, 0),
            generation: 8,
        };
        assert!(sampled.matches(weak, 8));
        assert!(!sampled.matches(weak, 9));
        assert!(!sampled.matches(Digest::of(b"new recipe"), 8));
    }
}
