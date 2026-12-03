use super::{cmdline_matches, task};
use crate::process::tree;
use std::fs::File;
use std::io;
use std::process::{Command, Stdio};

#[test]
fn a_candidate_that_exits_with_its_cmdline_open_is_skipped() {
    tree::with_parallel_children(|| {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let cmdline = File::open(task(child.id()).join("cmdline")).unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(!cmdline_matches(Ok(cmdline), b"the held helper").unwrap());
    })
    .unwrap();
}

#[test]
fn an_inaccessible_candidate_cannot_establish_launch_evidence() {
    let cmdline: io::Result<File> = Err(io::ErrorKind::PermissionDenied.into());
    let why = cmdline_matches(cmdline, b"the held helper").unwrap_err();
    assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
}
