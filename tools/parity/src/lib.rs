//! The Studio parity harness: Studio's own selection as the oracle, fastgate's beside it, and a
//! report of every difference.
//!
//! A difference is either a target the oracle selects and fastgate does not, which fails, or an
//! extra target fastgate selects, which is listed with the rule that added it and must match one
//! accepted explanation in [`explained`], or it fails too.

pub mod arms;
pub mod compare;
pub mod explained;
pub mod oracle;
pub mod runtime;
pub mod scratch;
pub mod side;
pub mod studio;

pub use compare::{Case, Report};
pub use oracle::{Answer, Status};

pub mod reference;
