/// A reason declared input verification failed. Messages omit input values.
///
/// A keyless reason says the target has no key by nature, such as a container image the machine
/// does not hold: the target runs and stores nothing, and the reason is no evidence that an input
/// changed, so it never stops a neighbour that shares the target's steps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unkeyable(pub String, bool);

impl Unkeyable {
    /// A look that failed: what it could not verify may have changed.
    pub fn new(why: String) -> Self {
        Self(why, false)
    }

    /// A target that has no key by nature, whatever its inputs hold.
    pub fn keyless(why: String) -> Self {
        Self(why, true)
    }

    pub fn is_keyless(&self) -> bool {
        self.1
    }
}
