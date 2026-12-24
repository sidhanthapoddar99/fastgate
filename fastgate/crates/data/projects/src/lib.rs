//! What fastgate keeps of each project on this machine, and removing it. The list, the preview of a
//! removal, the removal itself and the daily one of old temporary projects are all made of the same
//! parts, so what a preview shows is what goes. A project's own folder is never touched.

mod busy;
mod choice;
mod graphs;
mod holds;
mod list;
mod place;
mod removal;
#[cfg(test)]
mod tests;

pub use choice::{Choice, Chosen, Filter, Kept};
pub use graphs::{fold as fold_graphs, unused as unused_graphs};
pub use holds::Bytes;
pub use list::{Project, read, temporary};
pub use removal::{Removal, Removed, Stopped, Swept, sweep};
