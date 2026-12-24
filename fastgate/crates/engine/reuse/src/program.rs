//! One test program's own pass: the language-neutral facts its key holds, and the store of the
//! passes kept under such keys. A program keeps its pass, without running, while its key is one a
//! pass was stored under. The key holds the program's bytes, the libraries it loads, its working
//! folder, the files its command names, what the reads table promises it reads in the checkout,
//! and the words that say how it runs. A language crate finds each fact with its own tools.

mod folder;
mod key;
mod passes;
mod reads;

pub use folder::{Files, files, folder};
pub use key::{Facts, Key};
pub use passes::{Look, Mode, Passes, Under, storable};
pub use reads::{Reads, checkout};

/// A SHA-256 digest.
pub type Hash = [u8; 32];

/// Gives the digest of a file's bytes, `None` when it cannot be read.
pub type Hasher<'a> = &'a dyn Fn(&std::path::Path) -> Option<Hash>;

#[cfg(test)]
mod tests;
