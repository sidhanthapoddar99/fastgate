/// A reason declared input verification failed. Messages omit input values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unkeyable(pub String);

impl Unkeyable {
    pub fn new(why: String) -> Self {
        Self(why)
    }
}
