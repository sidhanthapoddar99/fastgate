//! The standalone hit path opens the existing home and queue without creating anything.

use crate::{commands::queue, frame::spec::Failure};
use fastgate_diag::Diagnostic;
use fastgate_home::{Home, Located};
use fastgate_queue::{Lease, Queue};

type Peek = (Queue, Vec<Diagnostic>);

pub(super) struct Open {
    located: Located,
    home: Home,
    peek: Option<Peek>,
}

impl Open {
    pub(super) fn for_run(try_read_only: bool) -> Result<Self, Failure> {
        let located = fastgate_home::locate()?;
        if try_read_only
            && let Some(home) = Home::existing(&located)?
            && let Some(peek) = queue::read_outer(&home)?
        {
            return Ok(Self {
                located,
                home,
                peek: Some(peek),
            });
        }
        let home = Home::open(&located)?;
        Ok(Self {
            located,
            home,
            peek: None,
        })
    }

    pub(super) fn home(&self) -> &Home {
        &self.home
    }

    pub(super) fn queue(
        &self,
        worker: bool,
    ) -> Result<(Queue, Vec<Diagnostic>, Option<Lease>), Failure> {
        if let Some((queue, warnings)) = &self.peek {
            return Ok((queue.clone(), warnings.clone(), None));
        }
        let (mut queue, warnings) = queue::open_for(&self.home)?;
        let enclosing = queue.enclosing_for_run(worker)?;
        Ok((queue, warnings, enclosing))
    }

    pub(super) fn for_execution(
        &self,
        queue: Queue,
        warnings: Vec<Diagnostic>,
    ) -> Result<(Option<Home>, Queue, Vec<Diagnostic>), Failure> {
        if self.peek.is_none() {
            return Ok((None, queue, warnings));
        }
        let home = Home::open(&self.located)?;
        let (mut queue, warnings) = queue::open_for(&home)?;
        if queue.enclosing_for_run(false)?.is_some() {
            return Err(super::machine::fault(
                "the run acquired an enclosing lease while checking saved passes",
            ));
        }
        Ok((Some(home), queue, warnings))
    }
}
