//! The store's file system primitives: pinned folders, durable writes and marks, the generation
//! pointer, the names, and the IDs a writer picks. Nothing here knows what a pass is.

pub(crate) mod file;
mod folder;
pub(crate) mod generation;
pub(crate) mod ids;
pub(crate) mod layout;

pub(crate) use folder::Folder;
