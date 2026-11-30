use super::{AccessMode, Grant, enforce};
use landlock::PathFd;
use rustix::net::{RecvAncillaryBuffer, RecvFlags, recvmsg};
use std::{
    fs, io,
    net::TcpListener,
    os::{
        fd::AsFd,
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    process::Command,
};

const FIXTURE: &str = "FAST_GATE_SANDBOX_KERNEL_TEST";

#[test]
fn only_granted_directories_and_internal_sockets_are_available() {
    if let Some(root) = std::env::var_os(FIXTURE) {
        child(Path::new(&root));
        return;
    }
    let fixture = tempfile::tempdir().expect("sandbox fixture");
    let root = fixture.path();
    for name in ["input", "scratch"] {
        fs::create_dir(root.join(name)).expect("fixture directory");
    }
    fs::write(root.join("input/visible"), b"allowed").expect("declared input");
    fs::write(root.join("hidden"), b"outside the rules").expect("outside input");
    let _listener = UnixListener::bind(root.join("input/peer")).expect("outside socket");
    let out = Command::new(std::env::current_exe().expect("test harness"))
        .args([
            "--exact",
            "sandbox::tests::only_granted_directories_and_internal_sockets_are_available",
            "--nocapture",
        ])
        .env(FIXTURE, root)
        .output()
        .expect("start child kernel probe");
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("probe output");
    assert!(
        stdout.contains("sandbox policy checked") || stdout.contains("sandbox launch refused"),
        "{stdout}"
    );
    print!("{stdout}");
}

fn child(root: &Path) {
    let input = PathFd::new(root.join("input")).expect("input directory");
    let scratch = PathFd::new(root.join("scratch")).expect("scratch directory");
    let grants = [
        Grant {
            fd: input.as_fd(),
            access: AccessMode::ReadOnly,
        },
        Grant {
            fd: scratch.as_fd(),
            access: AccessMode::Scratch,
        },
    ];
    match enforce(&grants) {
        Ok(()) => check_restrictions(root),
        Err(why) if why.kind() == io::ErrorKind::Unsupported => {
            println!("sandbox launch refused: {why}");
        }
        Err(why) => panic!("install the sandbox: {why}"),
    }
}

fn check_restrictions(root: &Path) {
    let input = root.join("input/visible");
    assert_eq!(fs::read(&input).expect("allow read"), b"allowed");
    denied(fs::write(input, b"changed"));
    denied(fs::read(root.join("hidden")));
    fs::write(root.join("scratch/result"), b"output").expect("allow scratch writes");
    denied(UnixStream::connect(root.join("input/peer")));
    denied(TcpListener::bind("127.0.0.1:0"));
    let (socket, _) = UnixStream::pair().expect("allow a private socket pair");
    let mut control = RecvAncillaryBuffer::default();
    assert_eq!(
        recvmsg(&socket, &mut [], &mut control, RecvFlags::DONTWAIT).unwrap_err(),
        rustix::io::Errno::PERM
    );
    println!("sandbox policy checked");
}

fn denied<T: std::fmt::Debug>(result: io::Result<T>) {
    let error = result.expect_err("an outside operation unexpectedly succeeded");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
}
