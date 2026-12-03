//! The keys built from the tree: the weak key W from a recipe, the facts folded into X, the pass
//! digest that the caller turns into the strong key K with the home's HMAC, and the gate root G.

mod facts;
mod gate;
mod recipe;

pub use facts::Facts;
pub use gate::Gate;
pub use recipe::{Recipe, Value};

use crate::frame::hasher;
use crate::{Digest, FORMAT};

/// H("pass", format, W, X). The strong key K is the home key's HMAC of this digest, applied by
/// the caller, which holds the key.
pub fn pass_digest(weak: &Digest, answers: &Digest) -> Digest {
    let mut hash = hasher(b"pass");
    hash.u32(FORMAT).digest(weak).digest(answers);
    hash.finish()
}
