//! Judging a target: [`driver`] takes any runner through its inventory, run and report and gathers
//! the [`evidence`]; [`verdict::decide`] turns it into one status per case and per target; and
//! [`mask`] hides secrets in the verdict for display, after it is decided.

pub(crate) mod connections;
pub mod driver;
pub mod evidence;
pub mod mask;
pub mod said;
pub mod tool_error;
pub mod verdict;
