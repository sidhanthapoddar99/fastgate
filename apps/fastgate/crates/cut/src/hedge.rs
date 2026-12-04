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
