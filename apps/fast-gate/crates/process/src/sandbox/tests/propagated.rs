//! Exercise the kernel write boundary independently of the mount watcher's early stop.

use super::{AccessMode, Grant, denied};
use fuser::{
    Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, INodeNo, LockOwner,
    MountOption, OpenFlags, ReplyAttr, ReplyEntry, ReplyOpen, ReplyWrite, Request, WriteFlags,
};
use landlock::PathFd;
use rustix::fs::{self, StatVfsMountFlags};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions, create_dir},
    io::Write,
    os::fd::AsFd,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const CASE: &str = "FAST_GATE_TEST_PROPAGATED_WRITE";
const FILE: INodeNo = INodeNo(2);
const TTL: Duration = Duration::from_secs(1);
const WAIT: Duration = Duration::from_secs(8);

#[test]
#[ignore = "requires bubblewrap and a host fusermount3 mount"]
fn landlock_refuses_a_write_through_a_propagated_writable_mount() {
    if std::env::var_os(CASE).is_some() {
        attempt_after_mount();
        return;
    }

    let fixture = tempfile::tempdir().unwrap();
    let mount = fixture.path().join("mount");
    let scratch = fixture.path().join("scratch");
    create_dir(&mount).unwrap();
    create_dir(&scratch).unwrap();
    let mut child = Command::new("/usr/bin/timeout")
        .args([
            "10s", "/usr/bin/bwrap", "--unshare-user", "--disable-userns", "--cap-drop",
            "ALL", "--die-with-parent", "--unshare-pid", "--proc", "/proc", "--ro-bind", "/usr",
            "/usr", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64", "--ro-bind",
        ])
        .arg(fixture.path())
        .args(["/visible", "--bind"])
        .arg(&scratch)
        .args(["/scratch", "--ro-bind"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "/probe", "--remount-ro", "/", "--setenv", CASE, "1", "/probe", "--exact",
            "sandbox::tests::propagated::landlock_refuses_a_write_through_a_propagated_writable_mount",
            "--include-ignored",
            "--nocapture",
        ])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while !scratch.join("ready").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "namespace probe exited early"
        );
        wait(deadline);
    }

    let mut config = Config::default();
    config.mount_options = vec![MountOption::RW, MountOption::DefaultPermissions];
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let mounted = fuser::spawn_mount(Witness(bytes.clone()), &mount, &config).unwrap();
    let status = child.wait().unwrap();
    // The mount itself admits the same write outside Landlock.
    write_file(&mount.join("witness"), b"control").unwrap();
    assert_eq!(*bytes.lock().unwrap(), b"control");
    mounted.umount_and_join().unwrap();
    assert!(status.success(), "{status}");
}

fn attempt_after_mount() {
    let writable = PathFd::new("/scratch").unwrap();
    crate::sandbox::enforce_writes(
        &[Grant {
            fd: writable.as_fd(),
            access: AccessMode::Scratch,
        }],
        false,
    )
    .unwrap();
    assert!(!Path::new("/visible/mount/witness").exists());
    File::create("/scratch/ready").unwrap();

    let deadline = Instant::now() + WAIT;
    let file = Path::new("/visible/mount/witness");
    while !file.exists() {
        wait(deadline);
    }
    let mount = fs::statvfs("/visible/mount").unwrap();
    assert!(!mount.f_flag.contains(StatVfsMountFlags::RDONLY));
    denied(write_file(file, b"outside"));
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    OpenOptions::new().write(true).open(path)?.write_all(bytes)
}

fn wait(deadline: Instant) {
    assert!(Instant::now() < deadline, "mount probe timed out");
    std::thread::sleep(Duration::from_millis(10));
}

struct Witness(Arc<Mutex<Vec<u8>>>);

impl Filesystem for Witness {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        if parent == INodeNo::ROOT && name == "witness" {
            reply.entry(&TTL, &attributes(FILE), fuser::Generation(0));
        } else {
            reply.error(Errno::ENOENT);
        }
    }

    fn getattr(&self, _: &Request, inode: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        reply.attr(&TTL, &attributes(inode));
    }

    fn open(&self, _: &Request, _: INodeNo, _: OpenFlags, _: bool, reply: ReplyOpen) {
        reply.opened(FileHandle(0), FopenFlags::FOPEN_DIRECT_IO);
    }

    fn write(
        &self,
        _: &Request,
        _: INodeNo,
        _: FileHandle,
        _: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        self.0.lock().unwrap().extend(data);
        reply.written(u32::try_from(data.len()).unwrap());
    }
}

fn attributes(ino: INodeNo) -> FileAttr {
    let (kind, perm) = if ino == INodeNo::ROOT {
        (FileType::Directory, 0o700)
    } else {
        (FileType::RegularFile, 0o600)
    };
    FileAttr {
        ino,
        size: 0,
        blocks: 0,
        atime: SystemTime::UNIX_EPOCH,
        mtime: SystemTime::UNIX_EPOCH,
        ctime: SystemTime::UNIX_EPOCH,
        crtime: SystemTime::UNIX_EPOCH,
        kind,
        perm,
        nlink: 1,
        uid: rustix::process::geteuid().as_raw(),
        gid: rustix::process::getegid().as_raw(),
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}
