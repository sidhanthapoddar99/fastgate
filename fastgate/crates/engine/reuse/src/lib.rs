//! What a program was built from and what it reads, as far as it can be known without a word of the
//! project: the files a compiler read, the ignored files that a run opened, and the shape of a Rust
//! source, which says whether an edit can change what a program does. The language crates run their
//! tools and hand their facts in. What no tool can say, a config names, and `reads` answers for it.

pub mod compiled;
pub mod observe;
pub mod program;
pub mod reads;
pub mod rust;
