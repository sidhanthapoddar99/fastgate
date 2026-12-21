//! The lists of known vulnerabilities on this machine: one table in fastgate's home, which a
//! refresh fills from OSV and every check reads.

mod archive;
mod changes;
mod fetch;
mod record;
mod refresh;
mod table;

pub use fetch::Source;
pub use record::Kind;
pub use refresh::{Every, Refreshed, When, confine, due, refresh};
pub use table::{Detail, ListState, Table, clear};

pub(crate) use record::Versions;
pub(crate) use table::Keep;
