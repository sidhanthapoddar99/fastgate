//! Files opened with care: only a regular file, never through a link and never blocking on a pipe;
//! bounded reads; atomic replacement; and advisory locks released when their owner is done.

pub mod atomic;
pub mod flock;
pub mod regular;
