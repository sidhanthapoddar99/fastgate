//! A pipe for output a filter reads: its read end waits at most a set time, so the reader can
//! also notice when it is told to stop, and its write end can be handed to a child.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Reader, Writer, pair, stdout_shares_stderr};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Reader, Writer, pair, stdout_shares_stderr};
