use super::{AccessMode, Grant, enforce};
use landlock::PathFd;
use rustix::net::{RecvAncillaryBuffer, RecvFlags, recvmsg};
use std::{
    fs, io,
    net::TcpListener,
    os::{
        fd::AsFd,
        unix::net::{UnixDatagram, UnixListener, UnixStream},
    },
    path::Path,
    process::Command,
};

mod propagated;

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

#[test]
fn only_the_assigned_pathname_socket_and_write_grants_are_usable() {
    const CASE: &str = "FAST_GATE_WRITE_BOUNDARY_KERNEL_TEST";
    if let Some(root) = std::env::var_os(CASE) {
        let root = Path::new(&root);
        let scratch = PathFd::new(root.join("scratch")).unwrap();
        let broker = PathFd::new(root.join("broker")).unwrap();
        let grants = [
            Grant {
                fd: scratch.as_fd(),
                access: AccessMode::Scratch,
            },
            Grant {
                fd: broker.as_fd(),
                access: AccessMode::QuerySocket,
            },
        ];
        if !super::pathname_socket_rules() {
            assert_eq!(
                super::enforce_writes(&grants, true).unwrap_err().kind(),
                io::ErrorKind::Unsupported,
            );
            return;
        }
        super::enforce_writes(&grants, true).unwrap();
        UnixStream::connect(root.join("broker")).expect("exact broker access");
        denied(UnixStream::connect(root.join("other")));
        denied(
            UnixDatagram::unbound()
                .unwrap()
                .send_to(b"outside", root.join("datagram")),
        );
        denied(fs::write(root.join("host-file"), b"overwritten"));
        denied(
            fs::OpenOptions::new()
                .write(true)
                .open(root.join("host-fifo")),
        );
        for device in ["/dev/random", "/dev/urandom"] {
            fs::File::open(device).expect("random device read open");
            denied(fs::OpenOptions::new().write(true).open(device));
        }
        fs::write(root.join("scratch/output"), b"inside").unwrap();
        return;
    }

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir(root.join("scratch")).unwrap();
    fs::write(root.join("host-file"), b"outside").unwrap();
    let _broker = UnixListener::bind(root.join("broker")).unwrap();
    let _other = UnixListener::bind(root.join("other")).unwrap();
    let datagram = UnixDatagram::bind(root.join("datagram")).unwrap();
    datagram.set_nonblocking(true).unwrap();
    let fifo = root.join("host-fifo");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    let _fifo = rustix::fs::open(
        fifo,
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sandbox::tests::only_the_assigned_pathname_socket_and_write_grants_are_usable",
            "--nocapture",
        ])
        .env(CASE, root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(root.join("host-file")).unwrap(), b"outside");
    let delivery = datagram.recv(&mut [0; 16]).unwrap_err();
    assert_eq!(delivery.kind(), io::ErrorKind::WouldBlock);
    if super::pathname_socket_rules() {
        assert_eq!(fs::read(root.join("scratch/output")).unwrap(), b"inside");
    }
}
