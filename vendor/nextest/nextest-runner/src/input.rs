// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Support for handling signals in nextest.

//! Compatibility for the controller when no terminal input is installed.

/// Terminal input belongs to the fast-gate front end.
#[derive(Clone, Copy, Debug)]
pub enum InputHandlerKind {
    /// No interactive events.
    Noop,
}

/// Whether this runner reads terminal input.
#[derive(Clone, Copy, Debug)]
pub enum InputHandlerStatus {
    /// This runner reads no terminal input.
    Disabled,
}

impl InputHandlerKind {
    pub(crate) fn build(self) -> InputHandler {
        InputHandler
    }
}

pub(crate) struct InputHandler;

impl InputHandler {
    pub(crate) fn status(&self) -> InputHandlerStatus {
        InputHandlerStatus::Disabled
    }

    pub(crate) async fn recv(&mut self) -> Option<InputEvent> {
        None
    }

    pub(crate) fn suspend(&mut self) {}

    pub(crate) fn resume(&mut self) {}
}

#[derive(Debug)]
pub(crate) enum InputEvent {
    Info,
    Enter,
}
