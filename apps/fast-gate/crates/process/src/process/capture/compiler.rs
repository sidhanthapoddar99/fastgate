//! Bind the compiler's CPU width to the staged process and its normal run checks.

use super::{WorkCheck, tree};
use fast_gate_diag::{Diagnostic, Result, codes::run::CANNOT_START};
use std::time::Instant;

/// The exact process-group leader staged at the producer gate.
#[derive(Clone, Copy)]
pub struct Producer {
    pid: u32,
    start: u64,
}

impl Producer {
    pub fn identity(self) -> (u32, u64) {
        (self.pid, self.start)
    }
}

/// The capture supervisor has proved this producer and its descendants are gone.
pub struct RetiredProducer(pub(super) Producer);

impl RetiredProducer {
    pub fn producer(self) -> Producer {
        self.0
    }
}

/// Whether the optional debit can authorize extra width and whether it may need returning.
#[derive(Clone, Copy)]
pub enum Reservation {
    Base,
    Funded,
    Uncertain,
}

#[derive(Clone, Copy)]
pub(super) struct Staged {
    pub(super) producer: Producer,
    pub(super) reservation: Reservation,
}

/// An optional CPU loan for one compiler payload.
pub trait CompilerCpu: Sync {
    fn reserve(&self, producer: Producer, deadline: Instant) -> Result<Reservation>;
    fn handoff(
        &self,
        producer: Producer,
        reservation: Reservation,
        deadline: Instant,
        check: WorkCheck<'_>,
        open: &mut dyn FnMut(u32) -> Result<()>,
    ) -> Result<()>;
    fn retired(&self, producer: RetiredProducer, deadline: Instant) -> Result<()>;
    fn warn(&self, cause: String);
}

#[derive(Clone, Copy)]
pub(super) struct Compiler<'a> {
    pub(super) check: WorkCheck<'a>,
    pub(super) cpu: &'a dyn CompilerCpu,
    /// The --checkers value index in argv, including the program at index zero.
    pub(super) checker_arg: usize,
}

impl Compiler<'_> {
    pub(super) fn reserve(self, pid: u32, deadline: Instant) -> Result<Staged> {
        let (_, start) = tree::group_start(pid as i32)
            .map_err(fault)?
            .filter(|(group, _)| *group == pid as i32)
            .ok_or_else(|| fault("the compiler group could not be verified"))?;
        let producer = Producer { pid, start };
        let reservation = self.cpu.reserve(producer, deadline)?;
        Ok(Staged {
            producer,
            reservation,
        })
    }

    pub(super) fn handoff(
        self,
        staged: Staged,
        deadline: Instant,
        open: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        self.cpu.handoff(
            staged.producer,
            staged.reservation,
            deadline,
            self.check,
            &mut |width| {
                let line: &[u8] = match width {
                    1 => b"start 1\n",
                    2 => b"start 2\n",
                    3 => b"start 3\n",
                    4 => b"start 4\n",
                    _ => return Err(fault("invalid compiler width")),
                };
                open(line)
            },
        )
    }

    pub(super) fn retired(self, staged: Staged, deadline: Instant) {
        if !matches!(staged.reservation, Reservation::Base)
            && let Err(error) = self.cpu.retired(RetiredProducer(staged.producer), deadline)
        {
            self.cpu.warn(format!(
                "could not confirm return; the extra lanes may stay charged until the lease ends. {}",
                error.cause,
            ));
        }
    }
}

fn fault(why: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&CANNOT_START, why.into()))
}
