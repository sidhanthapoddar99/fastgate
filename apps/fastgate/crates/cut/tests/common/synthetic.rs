//! A synthetic test target at the scale the decision must meet: 10,000 cases in 2,000 classes of
//! five, 20,000 labels, 100 of them common, and 20 extra labels a class, so 200,000 postings.

use fastgate_cut::{Random, RecordedCase, SplitMix64, TestsColumn};
use fastgate_segment::Seal;

use super::{FRESH, id, seal};

pub const CASES: u32 = 10_000;
pub const LABELS: u32 = 20_000;
pub const COMMON: u32 = 100;
pub const PER_CLASS: u32 = 5;
pub const ASKED: usize = 20;

/// The sealed target, and one extra label each of two classes asked, for a two-label change.
pub struct Synthetic {
    pub seal: Seal,
    pub two: [u32; 2],
}

pub fn build(seed: u64) -> Synthetic {
    let mut random = SplitMix64::new(seed);
    let mut cases = Vec::with_capacity(CASES as usize);
    let mut two = [0u32; 2];
    for class in 0..CASES / PER_CLASS {
        let asked = extra_labels(&mut random);
        if class < 2 {
            two[class as usize] = asked[0];
        }
        let mut extra = [0u8; 32];
        extra[..4].copy_from_slice(&class.to_le_bytes());
        for member in 0..PER_CLASS {
            cases.push(RecordedCase {
                id: id(class * PER_CLASS + member),
                extra,
                asked: asked.clone(),
                pass: FRESH,
            });
        }
    }
    let common: Vec<u32> = (0..COMMON).collect();
    let column = TestsColumn::build(cases, &common).expect("the synthetic column");
    Synthetic {
        seal: seal(LABELS, &column),
        two,
    }
}

/// [`ASKED`] distinct labels outside the common ones.
fn extra_labels(random: &mut SplitMix64) -> Vec<u32> {
    let mut asked = Vec::with_capacity(ASKED);
    while asked.len() < ASKED {
        let label = COMMON + (random.next_u64() % u64::from(LABELS - COMMON)) as u32;
        if !asked.contains(&label) {
            asked.push(label);
        }
    }
    asked
}
