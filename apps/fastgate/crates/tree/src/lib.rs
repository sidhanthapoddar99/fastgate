//! The question tree's values and their bytes, with no I/O.
//!
//! A unit that passed asked the kernel questions about paths. This crate holds what those questions
//! and their answers are as values: labels and their roots (the checkout, its parents, a tool, the
//! home, the host, a lane's artifacts and facts), the ask bits, the shape nodes that hold one
//! directory's questions, the answers and the facts. It holds their framing, an 8-byte
//! little-endian length before every field and one tag per node kind, the strict decoder with its
//! limits, and the keys built from them: the weak key W that names the recipe, the answer root X
//! that binds the questions to every answer, the strong key K that names W and X, the coverage
//! relation, the gate root and the pass record with its lane.
//!
//! It also holds the rule for names fastgate never opens, which every reader and recorder shares.

mod forbidden;

pub use forbidden::forbidden;

// Each dependency the crate declares but no code calls yet is held here, so Cargo's
// unused-dependency lint stays quiet. Remove a line once code uses the crate.
use sha2 as _;
