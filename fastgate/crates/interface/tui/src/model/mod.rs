//! What the pages work out from the document, once per document. Every function here is pure: it
//! gets what it needs, reads no clock, and says when something is not known.

pub(crate) mod aside;
pub(crate) mod causes;
pub(crate) mod graph;
pub(crate) mod look;
pub(crate) mod names;
pub(crate) mod runs;
pub(crate) mod shape;
pub(crate) mod speed;
pub(crate) mod spent;
pub(crate) mod study;
pub(crate) mod sum;
pub(crate) mod time;
pub(crate) mod totals;
pub(crate) mod worth;

/// The projects the document says are in temporary folders, by ID; none when that is not known.
pub(crate) fn temporary(doc: &fastgate_status::Status) -> &[String] {
    let read = doc.temporary.as_ref().and_then(fastgate_status::Part::read);
    read.map_or(&[], |known| &known.projects)
}
