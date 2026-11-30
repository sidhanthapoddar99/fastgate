//! Keep the reader's verifier outside the Landlock policy and private /tmp.

mod temporary;

use super::{
    DISPATCH, QueryBinding, QueryRole, Root, enforce_writes,
    mounts::{Device, Grant, bind},
    payload, payload_exit, query, shell_code, status_stream, take_text, use_null_input,
    verify_launcher_io, verify_output_io,
};
use crate::{deadline::MonotonicDeadline, process::reaper, sandbox::launch::Control};
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use rustix::io::{self as rxio, FdFlags};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::unix::{net::UnixStream, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, ExitStatus, Stdio},
};
use temporary::Temporary;

const HELPER: &str = "/tmp/.fast-gate-reader-exec";

#[derive(Deserialize, Serialize)]
struct Setup {
    cutoff: MonotonicDeadline,
    temporary: Temporary,
    devices: Vec<Device>,
    output: Grant,
    broker: Grant,
}

pub(super) fn launch(args: &mut impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let cutoff: MonotonicDeadline = serde_json::from_str(&take_text(args)?)?;
    let (directory, identity): (PathBuf, (u64, u64)) = serde_json::from_str(&take_text(args)?)?;
    let binding: QueryBinding = serde_json::from_str(&take_text(args)?)?;
    let temporary: PathBuf = serde_json::from_str(&take_text(args)?)?;
    let mut roots: Vec<Root> = serde_json::from_str(&take_text(args)?)?;
    let keys: Vec<String> = serde_json::from_str(&take_text(args)?)?;
    let payload_args: Vec<_> = args.collect();
    let original = payload(&mut payload_args.iter().cloned(), &keys)?;
    verify_launcher_io()?;
    cutoff.time_left()?;
    let output = super::open_dir(binding.root())?;
    let view_identity = Grant::identity(binding.root().to_owned(), fs::fstat(&output)?);
    view_identity.verify_read_only()?;
    let output_root = binding.root().to_owned();
    let server = query::Server::bind(&directory, identity, QueryRole::Reader, binding)?;
    let broker = Grant::identity(
        directory.join(QueryRole::Reader.socket_name()),
        fs::fstat(server.socket())?,
    );
    let (view, temp) = Temporary::claim(&temporary, &mut roots)?;
    let (mut argv, mut pins) = temporary::mounts(temp, &roots, &original)?;
    let (devices, device_pins) = Device::mount_all(&mut argv)?;
    pins.extend(device_pins);
    let helper = fs::open(
        "/proc/self/exe",
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    bind(&mut argv, &helper, Path::new(HELPER), "--ro-bind-fd")?;
    bind(&mut argv, &output, &output_root, "--ro-bind-fd")?;
    bind(&mut argv, server.directory(), &directory, "--ro-bind-fd")?;
    pins.extend([helper, output]);
    argv.push("--chdir".into());
    argv.push(std::env::current_dir()?.into_os_string());
    argv.extend(["--", HELPER, DISPATCH].map(OsString::from));
    argv.push(
        serde_json::to_string(&Setup {
            cutoff,
            temporary: view,
            devices,
            output: view_identity,
            broker,
        })?
        .into(),
    );
    argv.push(serde_json::to_string(&roots)?.into());
    argv.push(serde_json::to_string(&keys)?.into());
    argv.extend(payload_args);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env(query::READER_LOCATION, directory);
    let status = supervise(&server, &mut command, cutoff, &pins);
    drop(server);
    payload_exit(status?)
}

fn supervise(
    server: &query::Server,
    command: &mut Command,
    cutoff: MonotonicDeadline,
    pins: &[OwnedFd],
) -> io::Result<ExitStatus> {
    let (parent, stdin) = UnixStream::pair()?;
    let mut child = reaper::spawn(command.stdin(Stdio::from(OwnedFd::from(stdin))))?;
    command.stdin(Stdio::null());
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
    let status = std::thread::scope(|threads| {
        let watcher = (|| {
            for pin in pins.iter().chain([server.directory()]) {
                rxio::fcntl_setfd(pin, FdFlags::CLOEXEC)?;
            }
            std::thread::Builder::new().spawn_scoped(threads, || {
                if let Err(why) = server.serve(&pidfd, cutoff) {
                    eprintln!("fast-gate output query: {why}");
                }
            })
        })();
        if watcher.is_err() {
            let _ = pidfd_send_signal(&pidfd, Signal::KILL);
        }
        let status = child.wait()?;
        watcher?;
        Ok::<_, io::Error>(status)
    })?;
    let mut receipt = [0; 4];
    Control {
        stream: &parent,
        cutoff,
    }
    .read_exact(&mut receipt)?;
    let payload = ExitStatus::from_raw(i32::from_le_bytes(receipt));
    if status.code() != Some(shell_code(payload).into()) {
        return Err(io::Error::other(
            "the sandbox and reader exit statuses disagree",
        ));
    }
    Ok(payload)
}

pub(super) fn execute(args: &mut impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let setup: Setup = serde_json::from_str(&take_text(args)?)?;
    let roots: Vec<Root> = serde_json::from_str(&take_text(args)?)?;
    let keys: Vec<String> = serde_json::from_str(&take_text(args)?)?;
    let mut command = payload(args, &keys)?;
    verify_output_io()?;
    setup.temporary.verify()?;
    setup.output.verify_read_only()?;
    for device in &setup.devices {
        device.verify()?;
    }
    let status = status_stream()?;
    use_null_input().map_err(|why| io::Error::other(format!("verify reader stdin: {why}")))?;
    let handles = roots
        .iter()
        .map(Root::open)
        .collect::<io::Result<Vec<_>>>()?;
    enforce_writes(handles, Some(setup.broker.socket_handle()?))?;
    setup.cutoff.time_left()?;
    let ended = command.env("TMPDIR", "/tmp").status()?;
    Control {
        stream: &status,
        cutoff: setup.cutoff,
    }
    .write_all(&ended.into_raw().to_le_bytes())?;
    Ok(ExitCode::from(shell_code(ended)))
}
