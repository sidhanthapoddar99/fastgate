//! Chance that can be played again.

/// Numbers that follow from a seed, so that a failure can be seen again.
pub(in crate::tests) struct Dice(u64);

impl Dice {
    pub(in crate::tests) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub(in crate::tests) fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    /// Below `n`, and mostly small, so that the same few are met again and again.
    pub(in crate::tests) fn low(&mut self, n: u64) -> u64 {
        let n = self.below(n) + 1;
        self.below(n)
    }

    pub(in crate::tests) fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    pub(in crate::tests) fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize]
    }

    pub(in crate::tests) fn some<T: Copy>(&mut self, all: &[T], most: u64) -> Vec<T> {
        (0..self.below(most + 1)).map(|_| self.of(all)).collect()
    }
}

/// The seeds to play. The first third of `all` finds what an edit elsewhere breaks. `FG_GRAPH_SEEDS`
/// asks for `all`, for the first `100` or for `40..50`.
pub(in crate::tests) fn seeds(all: u64) -> std::ops::Range<u64> {
    let Ok(asked) = std::env::var("FG_GRAPH_SEEDS") else {
        return 0..all.div_ceil(3);
    };
    let number = |n: &str| {
        n.parse()
            .expect("FG_GRAPH_SEEDS is `all`, `100` or `40..50`")
    };
    match asked.split_once("..") {
        Some((from, to)) => number(from)..number(to),
        None if asked == "all" => 0..all,
        None => 0..number(&asked),
    }
}
