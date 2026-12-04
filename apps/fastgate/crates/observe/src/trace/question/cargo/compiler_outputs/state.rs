//! The exact temporary directory, source file and replacement epochs.

use super::{Actor, Inode, Interval};
use crate::cargo::compiler_output::Call;
use crate::{CargoFingerprintIdentity, CargoProgramCall};
use std::path::{Path, PathBuf};

pub(super) struct Destination {
    pub before: CargoFingerprintIdentity,
    pub phase: Name,
    pub calls: Vec<Call>,
    pub last: u64,
    pub retimed: bool,
    pub positive_read: bool,
    probe_compiler: Option<Actor>,
}

pub(super) enum Name {
    Old,
    Unlinked {
        actor: Actor,
        call: Call,
    },
    Moved {
        rename: Call,
        sample: Option<Inode>,
        retiming: Retiming,
    },
    Truncated {
        compiler: CargoProgramCall,
        writes: Writes,
    },
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Retiming {
    Untouched,
    Pending,
    Sampled,
}

pub(super) enum Writes {
    Empty,
    Written,
    Published,
}

impl Destination {
    pub fn new(before: CargoFingerprintIdentity) -> Self {
        Self {
            before,
            phase: Name::Old,
            calls: Vec::new(),
            last: 0,
            retimed: false,
            positive_read: false,
            probe_compiler: None,
        }
    }

    pub fn ordered(&mut self, time: Interval) -> bool {
        if time.start <= self.last || matches!(self.phase, Name::Refused) {
            self.phase = Name::Refused;
            return false;
        }
        self.last = time.end;
        true
    }

    pub fn unlink(&mut self, actor: Actor, call: Call, time: Interval) {
        self.phase = if self.ordered(time) && matches!(self.phase, Name::Old) {
            self.calls.push(call);
            Name::Unlinked { actor, call }
        } else {
            Name::Refused
        };
    }

    pub fn replace(&mut self, actor: Actor, rename: Call, time: Interval) -> Option<Option<Call>> {
        if !self.ordered(time) || self.probe_compiler.is_some_and(|probe| probe != actor) {
            return None;
        }
        let unlink = match self.phase {
            Name::Old => None,
            Name::Unlinked { actor: old, call } if actor == old => Some(call),
            _ => return None,
        };
        self.calls.push(rename);
        self.phase = Name::Moved {
            rename,
            sample: None,
            retiming: Retiming::Untouched,
        };
        Some(unlink)
    }

    pub fn truncate(&mut self, actor: Actor, call: Call, time: Interval) -> bool {
        if !self.ordered(time)
            || !matches!(self.phase, Name::Old)
            || self.probe_compiler.is_some_and(|probe| probe != actor)
        {
            self.phase = Name::Refused;
            return false;
        }
        self.calls.push(call);
        self.phase = Name::Truncated {
            compiler: actor.call(call.0, call.1),
            writes: Writes::Empty,
        };
        true
    }

    pub fn write(&mut self, open: Call, time: Interval) {
        if self.ordered(time)
            && let Name::Truncated { compiler, writes } = &mut self.phase
            && (compiler.order, compiler.pid) == open
            && !matches!(writes, Writes::Published)
        {
            *writes = Writes::Written;
        } else {
            self.phase = Name::Refused;
        }
    }

    pub fn old_probe(&mut self, compiler: Option<Actor>, call: Call, time: Interval) {
        if !self.ordered(time)
            || !matches!(self.phase, Name::Old)
            || self
                .probe_compiler
                .zip(compiler)
                .is_some_and(|(first, next)| first != next)
        {
            self.phase = Name::Refused;
            return;
        }
        self.probe_compiler = self.probe_compiler.or(compiler);
        self.calls.push(call);
    }

    pub fn opened(&mut self, call: Call, time: Interval) -> bool {
        if !self.exposed(time) {
            return false;
        }
        self.calls.push(call);
        true
    }

    pub fn ready(&self) -> bool {
        matches!(
            self.phase,
            Name::Moved { .. }
                | Name::Truncated {
                    writes: Writes::Written | Writes::Published,
                    ..
                }
        )
    }

    pub fn exposed(&mut self, time: Interval) -> bool {
        if !self.ordered(time) || !self.ready() {
            self.phase = Name::Refused;
            return false;
        }
        if let Name::Truncated { writes, .. } = &mut self.phase {
            *writes = Writes::Published;
        }
        true
    }

    pub fn sample(&mut self, sample: Inode) {
        if let Name::Moved {
            sample: previous,
            retiming,
            ..
        } = &mut self.phase
        {
            if previous.is_some_and(|first| {
                !first.agrees_identity(sample) || *retiming != Retiming::Pending && first != sample
            }) {
                self.phase = Name::Refused;
            } else {
                *previous = Some(sample);
                if *retiming == Retiming::Pending {
                    *retiming = Retiming::Sampled;
                }
            }
        }
    }

    pub fn read(&mut self, positive: bool, time: Interval) {
        if self.exposed(time) {
            self.positive_read |= positive;
        }
    }

    pub fn timestamp(&mut self, call: Call, time: Interval) {
        if self.opened(call, time) {
            self.retimed = true;
            if let Name::Moved { retiming, .. } = &mut self.phase {
                *retiming = Retiming::Pending;
            }
        }
    }
}

pub(super) struct Directory {
    pub actor: Actor,
    pub mkdir: Call,
    pub questions: Vec<Call>,
    pub phase: DirectoryLife,
    last: u64,
}

pub(super) enum DirectoryLife {
    Empty,
    Source(Source),
    Moved(Moved),
    Removed(Moved, Call),
    Refused,
}

pub(super) struct Source {
    pub path: PathBuf,
    pub open: Call,
    pub write: Option<Call>,
    pub sample: Option<Inode>,
    pub positive_read: bool,
}

pub(super) struct Moved {
    pub source: Source,
    pub destination: PathBuf,
    pub unlink: Option<Call>,
    pub compiler: CargoProgramCall,
}

impl Directory {
    pub fn new(actor: Actor, mkdir: Call) -> Self {
        Self {
            actor,
            mkdir,
            questions: vec![mkdir],
            phase: DirectoryLife::Empty,
            last: mkdir.0,
        }
    }

    pub fn check(&mut self, actor: Option<Actor>, time: Interval) -> bool {
        if actor != Some(self.actor)
            || time.start <= self.last
            || matches!(
                self.phase,
                DirectoryLife::Removed(..) | DirectoryLife::Refused
            )
        {
            self.phase = DirectoryLife::Refused;
            return false;
        }
        self.last = time.end;
        true
    }

    pub fn opened(&mut self, path: &Path, open: Call) -> bool {
        if !matches!(self.phase, DirectoryLife::Empty) {
            self.phase = DirectoryLife::Refused;
            return false;
        }
        self.phase = DirectoryLife::Source(Source {
            path: path.to_owned(),
            open,
            write: None,
            sample: None,
            positive_read: false,
        });
        self.questions.push(open);
        true
    }

    pub fn written(&mut self, call: Call, open: Call) {
        if let DirectoryLife::Source(source) = &mut self.phase
            && source.open == open
        {
            source.write = Some(call);
            // A source stamp taken before the final write cannot bind its bytes.
            source.sample = None;
        } else {
            self.phase = DirectoryLife::Refused;
        }
    }

    pub fn sampled(&mut self, call: Call, open: Call, sample: Inode) {
        if let DirectoryLife::Source(source) = &mut self.phase
            && source.open == open
        {
            source.sample = Some(sample);
            self.questions.push(call);
        }
    }

    pub fn read(&mut self, open: Call, positive: bool) {
        if let DirectoryLife::Source(source) = &mut self.phase
            && source.open == open
        {
            source.positive_read |= positive;
        } else {
            self.phase = DirectoryLife::Refused;
        }
    }

    pub fn moved(
        &mut self,
        source: &Path,
        destination: &Path,
        unlink: Option<Call>,
        compiler: CargoProgramCall,
        empty_allowed: bool,
    ) -> bool {
        let DirectoryLife::Source(file) =
            std::mem::replace(&mut self.phase, DirectoryLife::Refused)
        else {
            return false;
        };
        if file.path != source || file.write.is_none() && !empty_allowed {
            return false;
        }
        self.phase = DirectoryLife::Moved(Moved {
            source: file,
            destination: destination.to_owned(),
            unlink,
            compiler,
        });
        true
    }

    pub fn remove(&mut self, call: Call) {
        if let DirectoryLife::Moved(output) =
            std::mem::replace(&mut self.phase, DirectoryLife::Refused)
        {
            self.questions.push(call);
            self.phase = DirectoryLife::Removed(output, call);
        }
    }
}
