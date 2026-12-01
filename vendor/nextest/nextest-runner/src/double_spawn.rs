// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Fast-gate starts the native child through its own guard.

use std::path::Path;

/// Native child launch requires no double-spawn shim.
#[derive(Clone, Copy, Debug)]
pub struct DoubleSpawnInfo;

impl DoubleSpawnInfo {
    /// Uses ordinary guarded child execution.
    pub fn disabled() -> Self {
        Self
    }

    pub(crate) fn current_exe(&self) -> Option<&Path> {
        None
    }

    pub(crate) fn spawn_context(&self) -> Option<DoubleSpawnContext> {
        None
    }
}

pub(crate) struct DoubleSpawnContext;
