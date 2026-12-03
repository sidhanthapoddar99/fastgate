/// A bit per case in one inventory. Each group of four words covers a 256-case block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bits {
    len: u32,
    words: Vec<u64>,
}

impl Bits {
    pub(crate) fn none(len: u32) -> Self {
        Self::filled(len, 0)
    }

    pub(crate) fn all(len: u32) -> Self {
        Self::filled(len, u64::MAX)
    }

    fn filled(len: u32, word: u64) -> Self {
        let mut words = vec![word; len.div_ceil(64) as usize];
        if !len.is_multiple_of(64) {
            let last = words.len() - 1;
            words[last] &= (1 << (len % 64)) - 1;
        }
        Self { len, words }
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn any(&self) -> bool {
        self.words.iter().any(|&word| word != 0)
    }

    pub fn count(&self) -> u32 {
        self.words.iter().map(|word| word.count_ones()).sum()
    }

    pub fn has(&self, case: u32) -> bool {
        self.words
            .get(case as usize / 64)
            .is_some_and(|word| word & (1 << (case % 64)) != 0)
    }

    /// `case` is a position already checked against this inventory.
    pub(crate) fn set(&mut self, case: u32) {
        self.words[case as usize / 64] |= 1 << (case % 64);
    }

    pub(crate) fn clear(&mut self, case: u32) {
        self.words[case as usize / 64] &= !(1 << (case % 64));
    }

    pub fn ones(&self) -> impl Iterator<Item = u32> + '_ {
        self.words.iter().enumerate().flat_map(|(index, &word)| {
            let mut word = word;
            std::iter::from_fn(move || {
                let bit = word.trailing_zeros();
                if word == 0 {
                    return None;
                }
                word &= word - 1;
                Some(index as u32 * 64 + bit)
            })
        })
    }

    pub(crate) fn intersect(&mut self, other: &Self) {
        self.combine(other, |left, right| left & right);
    }

    pub(crate) fn union(&mut self, other: &Self) {
        self.combine(other, |left, right| left | right);
    }

    pub(crate) fn exclude(&mut self, other: &Self) {
        self.combine(other, |left, right| left & !right);
    }

    fn combine(&mut self, other: &Self, op: impl Fn(u64, u64) -> u64) {
        for (word, &right) in self.words.iter_mut().zip(&other.words) {
            *word = op(*word, right);
        }
    }
}
