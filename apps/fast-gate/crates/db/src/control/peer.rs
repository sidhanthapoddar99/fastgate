//! Requests from an authenticated local test worker.

use super::message::{Reply, Request, receive, send};
use super::worker_copy;
use crate::lease::Lease;
use crate::{handout, procs, runfile::RunFile};
use std::collections::BTreeSet;
use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

pub(super) struct Peer {
    stream: UnixStream,
    worker: Option<JoinHandle<()>>,
}

impl Peer {
    pub(super) fn start(
        stream: UnixStream,
        run: &Arc<RunFile>,
        stop: &Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let credentials = rustix::net::sockopt::socket_peercred(&stream)?;
        if credentials.uid != rustix::process::getuid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        stream.set_nonblocking(false)?;
        let pid = credentials.pid.as_raw_nonzero().get() as u32;
        let born = procs::start_time(pid)?.ok_or_else(|| io::Error::other("client retired"))?;
        let reader = stream.try_clone()?;
        let run = Arc::clone(run);
        let stop = Arc::clone(stop);
        let worker = thread::Builder::new()
            .name("database-client".into())
            .spawn(move || {
                let _ = requests(reader, &run, pid, &born, &stop);
            })?;
        Ok(Self {
            stream,
            worker: Some(worker),
        })
    }

    pub(super) fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn disconnect(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.disconnect();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn requests(
    mut stream: UnixStream,
    run: &RunFile,
    pid: u32,
    born: &str,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut copies = Copies::default();
    // A disconnected socket does not say anything about its borrower's descendants.
    requests_on(&mut stream, &mut reader, run, pid, born, stop, &mut copies)
}

fn requests_on(
    stream: &mut UnixStream,
    reader: &mut BufReader<UnixStream>,
    run: &RunFile,
    pid: u32,
    born: &str,
    stop: &AtomicBool,
    copies: &mut Copies,
) -> io::Result<()> {
    while let Some(request) = receive::<Request>(reader)? {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if procs::start_time(pid)?.as_deref() != Some(born) {
            return Err(io::Error::other("client retired"));
        }
        let result = copies.dispatch(run, pid, request, stop);
        send(
            stream,
            &result.unwrap_or_else(|d| Reply::Error { cause: d.cause }),
        )?;
    }
    Ok(())
}

#[derive(Default)]
struct Copies {
    leased: BTreeSet<String>,
    worker: Option<handout::Handed>,
}

impl Copies {
    fn dispatch(
        &mut self,
        run: &RunFile,
        pid: u32,
        request: Request,
        stop: &AtomicBool,
    ) -> fast_gate_diag::Result<Reply> {
        match request {
            Request::Copy { case } => self.take(run, pid, case.as_deref(), stop).map(copied),
            Request::WorkerCopy => self.worker_copy(run, pid, stop).map(copied),
            Request::Drop { name } => {
                if !self.leased.contains(&name) {
                    return Err(handout::foreign_copy(&name));
                }
                handout::drop_in(run, &name, pid, Some(stop))?;
                self.forget(&name);
                Ok(Reply::Dropped)
            }
            Request::Park { name } if self.leased.contains(&name) => {
                self.can_park(run, &name)?;
                worker_copy::switch(run, pid, &name, true)?;
                Ok(Reply::Parked)
            }
            Request::Resume { name } if self.leased.contains(&name) => {
                worker_copy::switch(run, pid, &name, false)?;
                Ok(Reply::Resumed)
            }
            _ => Err(worker_copy::wrong_peer()),
        }
    }

    fn can_park(&self, run: &RunFile, name: &str) -> fast_gate_diag::Result<()> {
        for other in self.leased.iter().filter(|other| other.as_str() != name) {
            if !Lease::read(&Lease::path(&run.cases_dir, other))?.online() {
                return Err(worker_copy::wrong_peer());
            }
        }
        Ok(())
    }

    fn take(
        &mut self,
        run: &RunFile,
        pid: u32,
        case: Option<&str>,
        stop: &AtomicBool,
    ) -> fast_gate_diag::Result<handout::Handed> {
        let copy = handout::copy_in(run, case, pid, Some(stop))?;
        self.leased.insert(copy.name.clone());
        Ok(copy)
    }

    fn worker_copy(
        &mut self,
        run: &RunFile,
        pid: u32,
        stop: &AtomicBool,
    ) -> fast_gate_diag::Result<handout::Handed> {
        if let Some(copy) = &self.worker {
            if !Lease::read(&Lease::path(&run.cases_dir, &copy.name))?.online() {
                return Err(worker_copy::wrong_peer());
            }
            return Ok(copy.clone());
        }
        // No case identity means no exact CREATEDB grant or case-filtered hook can apply.
        let copy = self.take(run, pid, None, stop)?;
        self.worker = Some(copy.clone());
        Ok(copy)
    }

    fn forget(&mut self, name: &str) {
        self.leased.remove(name);
        if self.worker.as_ref().is_some_and(|copy| copy.name == name) {
            self.worker = None;
        }
    }
}

fn copied(copy: handout::Handed) -> Reply {
    Reply::Copied {
        copy: Box::new(copy),
    }
}
