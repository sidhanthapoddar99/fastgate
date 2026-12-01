// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Support for handling signals in nextest.

//! Dispatcher shutdown reasons. Fast-gate owns process signals.

use crate::errors::SignalHandlerSetupError;

/// Signals are handled by the enclosing fast-gate process guard.
#[derive(Clone, Copy, Debug)]
pub enum SignalHandlerKind {
    /// Do not install another signal handler.
    Noop,
}

impl SignalHandlerKind {
    pub(crate) fn build(self) -> Result<SignalHandler, SignalHandlerSetupError> {
        Ok(SignalHandler)
    }
}

pub(crate) struct SignalHandler;

impl SignalHandler {
    pub(crate) async fn recv(&mut self) -> Option<SignalEvent> {
        None
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum SignalEvent {
    #[cfg(unix)]
    JobControl(JobControlEvent),
    Shutdown(ShutdownEvent),
    #[cfg_attr(not(unix), expect(dead_code))]
    Info(SignalInfoEvent),
}

// A job-control related signal event.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum JobControlEvent {
    #[cfg(unix)]
    Stop,
    #[cfg(unix)]
    Continue,
}

// A signal event that should cause a shutdown to happen.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ShutdownSignalEvent {
    #[cfg(unix)]
    Hangup,
    #[cfg(unix)]
    Term,
    #[cfg(unix)]
    Quit,
    Interrupt,
}

impl ShutdownSignalEvent {
    #[cfg(test)]
    pub(crate) const ALL_VARIANTS: &'static [Self] = &[
        #[cfg(unix)]
        Self::Hangup,
        #[cfg(unix)]
        Self::Term,
        #[cfg(unix)]
        Self::Quit,
        Self::Interrupt,
    ];
}

// An event that should cause a shutdown to happen.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ShutdownEvent {
    /// A signal was received from the OS.
    Signal(ShutdownSignalEvent),
    /// A test failure occurred with immediate termination mode.
    TestFailureImmediate,
}

impl ShutdownEvent {
    // On Unix, send SIGTERM for termination (global timeout, test failure with immediate mode).
    #[cfg(unix)]
    pub(crate) const TERMINATE: Self = Self::Signal(ShutdownSignalEvent::Term);

    // On Windows, the best we can do is to interrupt the process.
    #[cfg(not(unix))]
    pub(crate) const TERMINATE: Self = Self::Signal(ShutdownSignalEvent::Interrupt);
}

// A signal event to query information about tests.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum SignalInfoEvent {
    /// SIGUSR1
    #[cfg(unix)]
    Usr1,

    /// SIGINFO
    #[cfg(unix)]
    Info,
}
