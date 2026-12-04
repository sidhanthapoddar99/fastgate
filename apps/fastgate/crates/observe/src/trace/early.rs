//! A child can run before its parent's clone or vfork return prints its PID.

use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Events {
    held: BTreeMap<u32, Vec<(usize, String)>>,
    ready: BTreeMap<usize, (u32, String)>,
}

impl Events {
    pub(super) fn hold(&mut self, pid: u32, position: usize, event: &str) {
        self.held
            .entry(pid)
            .or_default()
            .push((position, event.to_owned()));
    }

    pub(super) fn claim(&mut self, pid: u32) {
        if let Some(events) = self.held.remove(&pid) {
            self.ready.extend(
                events
                    .into_iter()
                    .map(|(position, event)| (position, (pid, event))),
            );
        }
    }

    /// The earliest claimed event, with its stream position, its process and its text.
    pub(super) fn next(&mut self) -> Option<(usize, u32, String)> {
        self.ready
            .pop_first()
            .map(|(position, (pid, event))| (position, pid, event))
    }

    /// Numeric context for a refusal. The held syscall text is never printed.
    pub(super) fn first_missing(&self) -> Option<(u32, usize)> {
        self.held
            .iter()
            .filter_map(|(&pid, events)| events.first().map(|(at, _)| (pid, *at)))
            .min_by_key(|&(_, at)| at)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.held.is_empty() && self.ready.is_empty()
    }
}
