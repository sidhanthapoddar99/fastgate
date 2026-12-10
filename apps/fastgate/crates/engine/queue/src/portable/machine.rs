//! Host resources used for portable, advisory admission: the machine's non-Linux half, plus the
//! host name and the portable store's own unread error.

// The portable store names machine errors by cause alone, so the shared half's by-file error
// and its pressure reader are unused here.
#[allow(dead_code, unreachable_pub)]
#[path = "../machine/other.rs"]
mod shared;

pub use shared::*;

use fastgate_diag::{Diagnostic, codes::queue as code};
use sysinfo::System;

pub fn host() -> Option<String> {
    System::host_name().ok()
}

pub fn unreadable(why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(&code::MACHINE_UNREADABLE, why.to_string()).into()
}
