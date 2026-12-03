//! The two points a test may reach into while an object is read between two stamps: the clock
//! that settles the first stamp, and the moment after the contents were read and before the
//! second stamp.

use crate::Coarse;

pub(crate) struct Probe<'a> {
    pub(crate) between: &'a dyn Fn(),
    pub(crate) coarse: &'a dyn Fn() -> Coarse,
}

impl Probe<'static> {
    /// The live clock and nothing between the stamps.
    pub(crate) const LIVE: Self = Self {
        between: &|| {},
        coarse: &Coarse::now,
    };
}
