#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub source: &'static str,
}

impl Usage {
    /// Sum observations only when both were measured by the same counter.
    pub fn combine(self, other: Self) -> Option<Self> {
        (self.source == other.source).then_some(Self {
            bytes: self.bytes.checked_add(other.bytes)?,
            source: self.source,
        })
    }
}
