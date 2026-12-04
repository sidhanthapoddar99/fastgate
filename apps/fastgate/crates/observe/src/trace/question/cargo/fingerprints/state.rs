//! The history of a single exact, pre-existing fingerprint.

use crate::cargo::FingerprintKind;
use crate::{
    CargoArtifactVersion, CargoFingerprintIdentity, CargoFingerprintReplacement,
    CargoFingerprintRewrite,
};
use std::path::PathBuf;

pub(super) type Call = (u64, u32);

#[derive(Clone, Copy)]
pub(in crate::trace::question::cargo) struct Interval {
    pub start: u64,
    pub end: u64,
}

pub(super) struct Fingerprint {
    before: CargoFingerprintIdentity,
    kind: FingerprintKind,
    phase: Phase,
    old_reads: Vec<Call>,
    new_reads: Vec<Call>,
    writes: Vec<Call>,
    metadata: Vec<Call>,
    overwrite_tainted: bool,
    retimed: bool,
    last: u64,
}

#[derive(Clone, Copy)]
enum Phase {
    Old,
    Unlinked { unlink: Call },
    AwaitingWrite(CargoFingerprintReplacement),
    Written(CargoFingerprintReplacement),
    Refused,
}

pub(super) enum Event {
    Read(Call),
    Consume(Call),
    Timestamp { read: Call, call: Call },
    Inspect,
    Unlink(Call),
    Truncate(Call),
    PositiveWrite(Call),
    Rename { source: Call, rename: Call },
}

impl Fingerprint {
    pub fn new(before: CargoFingerprintIdentity, kind: FingerprintKind) -> Self {
        Self {
            before,
            kind,
            phase: Phase::Old,
            old_reads: Vec::new(),
            new_reads: Vec::new(),
            writes: Vec::new(),
            metadata: Vec::new(),
            overwrite_tainted: false,
            retimed: false,
            last: 0,
        }
    }

    pub fn refuse(&mut self) {
        self.phase = Phase::Refused;
    }

    pub fn is_overwrite_candidate(&self) -> bool {
        !self.is_invoked_timestamp()
    }

    pub fn awaits_recreate(&self) -> bool {
        matches!(self.phase, Phase::Unlinked { .. })
    }

    pub fn metadata(&mut self, call: Call, verified: bool, time: Interval) {
        if !verified
            || time.start < self.last
            || !matches!(self.phase, Phase::Old | Phase::Written(_))
        {
            self.overwrite_tainted = true;
        } else {
            self.metadata.push(call);
            // Even an unchanged stat must not overlap the replacement whose context it proves.
            self.last = time.end;
        }
    }

    pub fn step(&mut self, event: Event, time: Interval) {
        if time.start < self.last || !self.valid(&event) {
            self.refuse();
            return;
        }
        self.last = time.end;
        self.phase = self.advance(event);
    }

    fn advance(&mut self, event: Event) -> Phase {
        match event {
            Event::Read(_) | Event::Consume(_) | Event::Timestamp { .. } | Event::Inspect => {
                self.observe(event)
            }
            Event::Unlink(_)
            | Event::Truncate(_)
            | Event::PositiveWrite(_)
            | Event::Rename { .. } => self.replace(event),
        }
    }

    fn observe(&mut self, event: Event) -> Phase {
        match (self.phase, event) {
            (Phase::Old, Event::Read(call)) => {
                self.old_reads.push(call);
                Phase::Old
            }
            (Phase::Old, Event::Consume(open)) if self.old_reads.contains(&open) => Phase::Old,
            (Phase::Written(how), Event::Consume(open)) if self.new_reads.contains(&open) => {
                Phase::Written(how)
            }
            (Phase::Written(how), Event::Timestamp { read, call })
                if self.new_reads.contains(&read)
                    || self.is_overwrite_candidate()
                        && self.old_reads.is_empty()
                        && writes_from(how, read) =>
            {
                self.retimed = true;
                if self.is_overwrite_candidate() {
                    self.metadata.push(call);
                }
                Phase::Written(how)
            }
            (Phase::Written(how), Event::Read(call)) => {
                self.new_reads.push(call);
                Phase::Written(how)
            }
            (Phase::Written(how), Event::Inspect) => Phase::Written(how),
            _ => Phase::Refused,
        }
    }

    fn replace(&mut self, event: Event) -> Phase {
        match (self.phase, event) {
            (Phase::Old, Event::Unlink(unlink)) if self.old_reads.is_empty() => {
                Phase::Unlinked { unlink }
            }
            (Phase::Unlinked { unlink }, Event::Truncate(open)) => {
                self.writes.push(open);
                Phase::AwaitingWrite(CargoFingerprintReplacement::UnlinkRecreate { unlink, open })
            }
            (
                Phase::Old | Phase::AwaitingWrite(CargoFingerprintReplacement::Truncate { .. }),
                Event::Truncate(open),
            )
            | (
                Phase::Written(CargoFingerprintReplacement::Truncate { .. }),
                Event::Truncate(open),
            ) if self.new_reads.is_empty() => {
                self.writes.push(open);
                Phase::AwaitingWrite(CargoFingerprintReplacement::Truncate { open })
            }
            (Phase::AwaitingWrite(how), Event::PositiveWrite(writer))
                if writes_from(how, writer) =>
            {
                Phase::Written(how)
            }
            (Phase::Written(how), Event::PositiveWrite(writer))
                if writes_from(how, writer) && self.new_reads.is_empty() =>
            {
                Phase::Written(how)
            }
            (Phase::Old, Event::Rename { source, rename }) => {
                Phase::Written(CargoFingerprintReplacement::Rename { source, rename })
            }
            _ => Phase::Refused,
        }
    }

    fn valid(&self, event: &Event) -> bool {
        if !self.is_invoked_timestamp() {
            return true;
        }
        match event {
            Event::Truncate(_) => matches!(self.phase, Phase::Old),
            Event::Read(_) | Event::Consume(_) | Event::Inspect => {
                matches!(self.phase, Phase::Written(_))
            }
            Event::PositiveWrite(_) => true,
            Event::Timestamp { .. } | Event::Rename { .. } | Event::Unlink(_) => false,
        }
    }

    pub fn is_invoked_timestamp(&self) -> bool {
        self.kind == FingerprintKind::InvokedTimestamp
    }

    pub fn replacement_ready(&self) -> bool {
        matches!(self.phase, Phase::Written(_))
            && (self.is_invoked_timestamp() || !self.old_reads.is_empty() || self.overwrite_ready())
    }

    fn overwrite_ready(&self) -> bool {
        self.old_reads.is_empty()
            && self.is_overwrite_candidate()
            && !self.overwrite_tainted
            && matches!(
                self.phase,
                Phase::Written(
                    CargoFingerprintReplacement::Truncate { .. }
                        | CargoFingerprintReplacement::UnlinkRecreate { .. }
                )
            )
    }

    fn overwrite_calls(&self) -> Option<Vec<Call>> {
        if !self.overwrite_ready() {
            return None;
        }
        let mut calls = self.metadata.clone();
        calls.extend(self.writes.iter().chain(&self.new_reads).copied());
        if let Phase::Written(CargoFingerprintReplacement::UnlinkRecreate { unlink, .. }) =
            self.phase
        {
            calls.push(unlink);
        }
        calls.sort_unstable();
        calls.dedup();
        Some(calls)
    }

    pub fn finish(
        self,
        path: PathBuf,
        after: CargoArtifactVersion,
        trusted: bool,
    ) -> Option<CargoFingerprintRewrite> {
        let Phase::Written(replacement) = self.phase else {
            return None;
        };
        if !self.replacement_ready()
            || !self.before.same_mount(after.identity())
            || self.retimed && !trusted
        {
            return None;
        }
        match replacement {
            CargoFingerprintReplacement::Truncate { .. } if self.before != after.identity() => {
                return None;
            }
            // A different birth time proves a new generation even when an unlink frees an
            // inode number that this create immediately reuses.
            CargoFingerprintReplacement::Rename { .. }
            | CargoFingerprintReplacement::UnlinkRecreate { .. }
                if self.before == after.identity() =>
            {
                return None;
            }
            _ => {}
        }
        let overwrite_calls = self.overwrite_calls();
        if (self.retimed || overwrite_calls.is_some()) && after.size() == 0 {
            return None;
        }
        Some(CargoFingerprintRewrite {
            path,
            old_reads: self.old_reads,
            new_reads: self.new_reads,
            writes: self.writes,
            replacement,
            kind: self.kind,
            before: self.before,
            after,
            overwrite_calls,
        })
    }
}

fn writes_from(how: CargoFingerprintReplacement, writer: Call) -> bool {
    match how {
        CargoFingerprintReplacement::Truncate { open }
        | CargoFingerprintReplacement::UnlinkRecreate { open, .. } => open == writer,
        CargoFingerprintReplacement::Rename { .. } => false,
    }
}

#[cfg(test)]
mod generation;
