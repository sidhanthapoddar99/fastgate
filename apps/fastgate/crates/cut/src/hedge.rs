use crate::Bits;

/// The caller supplies random words for independent one-percent draws.
pub trait Random {
    fn next_u64(&mut self) -> u64;
}

impl<F: FnMut() -> u64> Random for F {
    fn next_u64(&mut self) -> u64 {
        self()
    }
}

/// A deterministic generator for reproducible decisions. Use a fresh seed for each live hedge.
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }
}

impl Random for SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let word = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        let word = (word ^ (word >> 27)).wrapping_mul(0x94d049bb133111eb);
        word ^ (word >> 31)
    }
}

pub(crate) fn sample(cut: &Bits, hedge: &mut Bits, random: &mut impl Random) {
    for case in cut.ones() {
        if random.next_u64() <= u64::MAX / 100 {
            hedge.set(case);
        }
    }
}

/// Selects a uniform one-percent sample, rounded up, and also the oldest pass.
pub fn landing_sample<T: Copy>(mut eligible: Vec<(T, u64)>, random: &mut impl Random) -> Vec<T> {
    let Some(oldest) = eligible
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, time))| *time)
        .map(|(index, _)| index)
    else {
        return Vec::new();
    };
    // Retain the position in the draw; the oldest case is also a valid uniform sample.
    let oldest_case = eligible[oldest].0;
    let count = eligible.len().div_ceil(100);
    let mut oldest_index = oldest;
    let mut sample = Vec::with_capacity(count + 1);
    for index in 0..count {
        let picked = index + index_below(random, eligible.len() - index);
        eligible.swap(index, picked);
        sample.push(eligible[index].0);
        if oldest_index == picked {
            oldest_index = index;
        } else if oldest_index == index {
            oldest_index = picked;
        }
    }
    if oldest_index >= count {
        sample.push(oldest_case);
    }
    sample
}

/// A uniform order whose restriction to any later eligible subset is still uniform.
pub fn shuffle<T>(entries: &mut [T], random: &mut impl Random) {
    for index in 0..entries.len().saturating_sub(1) {
        let picked = index + index_below(random, entries.len() - index);
        entries.swap(index, picked);
    }
}

fn index_below(random: &mut impl Random, upper: usize) -> usize {
    let upper = upper as u64;
    let bound = u64::MAX - (u64::MAX % upper);
    loop {
        let word = random.next_u64();
        if word < bound {
            return (word % upper) as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_always_samples_a_cut_and_the_oldest_pass() {
        assert_eq!(landing_sample(vec![(3, 8)], &mut || 0), [3]);
        let passes = (0..101).map(|case| (case, 101 - case)).collect();
        assert_eq!(landing_sample(passes, &mut || 0), [0, 1, 100]);
        assert_eq!(landing_sample(vec![(1, 7), (2, 8)], &mut || 0), [1]);
        assert!(landing_sample::<u64>(Vec::new(), &mut || 0).is_empty());
    }
}
