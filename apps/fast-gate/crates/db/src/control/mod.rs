//! The session's local copy/drop endpoint. One connection can serve a test worker's whole run.
//! The socket is private to this user. The kernel identifies its peer, and drop checks its lease.

pub(crate) mod message;
mod peer;
mod worker_copy;

use crate::runfile::RunFile;
use fast_gate_diag::{Diagnostic, codes::db as code};
use std::io;
use std::os::unix::{fs::DirBuilderExt, net::UnixListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The path the session sets for a worker that uses the control protocol.
pub const SOCKET_ENV: &str = "FASTGATE_DB_CONTROL_SOCKET";

#[derive(Debug)]
pub struct Control {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<io::Result<()>>>,
}

impl Control {
    /// Bind the endpoint before launching the session command.
    pub fn start(run: &RunFile) -> fast_gate_diag::Result<Self> {
        let directory = crate::lock::admission_dir()
            .map_err(failed)?
            .join(format!("control-{}", run.run));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(failed)?;
        let path = directory.join("control.sock");
        let mut control = Self {
            path,
            stop: Arc::new(AtomicBool::new(false)),
            listener: None,
        };
        let socket = UnixListener::bind(&control.path).map_err(failed)?;
        socket.set_nonblocking(true).map_err(failed)?;
        let context = Arc::new(run.clone());
        let stop = Arc::clone(&control.stop);
        let listener = thread::Builder::new()
            .name("database-control".into())
            .spawn(move || accept(socket, &context, &stop))
            .map_err(failed)?;
        control.listener = Some(listener);
        Ok(control)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop admitting requests and join peers before ending the database run.
    pub fn close(mut self) -> fast_gate_diag::Result<()> {
        self.finish().map_err(failed)
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(listener) = self.listener.take() else {
            return Ok(());
        };
        self.stop.store(true, Ordering::Release);
        listener.thread().unpark();
        listener
            .join()
            .map_err(|_| io::Error::other("database control thread panicked"))?
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.finish();
        let _ = std::fs::remove_file(&self.path);
        if let Some(directory) = self.path.parent() {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

fn accept(socket: UnixListener, run: &Arc<RunFile>, stop: &Arc<AtomicBool>) -> io::Result<()> {
    let limit = run.capacity.map_or(32, |capacity| capacity.test_threads) as usize + 1;
    let mut peers: Vec<peer::Peer> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        match socket.accept() {
            Ok((stream, _)) => {
                peers.retain(|peer| !peer.finished());
                if peers.len() < limit
                    && let Ok(peer) = peer::Peer::start(stream, run, stop)
                {
                    peers.push(peer);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(10));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    for peer in &peers {
        peer.disconnect();
    }
    Ok(())
}

fn failed(e: io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::BAD_STATE,
        format!("database control endpoint: {e}"),
    ))
}
