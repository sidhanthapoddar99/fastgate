//! Keep the reader's exact view verifier outside its Landlock policy.

use super::{
    DISPATCH, QueryBinding, QueryRole, payload_exit, query, take_text, verify_launcher_io,
};
use crate::{deadline::MonotonicDeadline, process::reaper};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::{
    ffi::OsString,
    io,
    path::PathBuf,
    process::{Command, ExitCode},
};

pub(super) fn launch(args: &mut impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let cutoff: MonotonicDeadline = serde_json::from_str(&take_text(args)?)?;
    let (directory, identity): (PathBuf, (u64, u64)) = serde_json::from_str(&take_text(args)?)?;
    let binding: QueryBinding = serde_json::from_str(&take_text(args)?)?;
    verify_launcher_io()?;
    cutoff.time_left()?;
    let server = query::Server::bind(&directory, identity, QueryRole::Reader, binding)?;
    let mut child = reaper::spawn(
        Command::new("/proc/self/exe")
            .arg(DISPATCH)
            .args(args)
            .env(query::READER_LOCATION, directory),
    )?;
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
    let status = std::thread::scope(|threads| {
        let watcher = std::thread::Builder::new().spawn_scoped(threads, || {
            if let Err(why) = server.serve(&pidfd, cutoff) {
                eprintln!("fast-gate output query: {why}");
            }
        });
        if watcher.is_err() {
            let _ = pidfd_send_signal(&pidfd, Signal::KILL);
        }
        let status = child.wait()?;
        watcher?;
        Ok::<_, io::Error>(status)
    })?;
    drop(server);
    payload_exit(status)
}
