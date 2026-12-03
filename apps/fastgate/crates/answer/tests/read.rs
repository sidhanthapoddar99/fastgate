use crate::common::Tree;
use fastgate_answer::{End, Kind, LastLink, LeaseProof, NoLease, Refused, stat_pass};
use rustix::{
    fs::{CWD, FileType, Mode, mknodat},
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::Path,
};

#[test]
fn a_guarded_read_gives_the_content_digest_and_the_settled_stamp() {
    let tree = Tree::new();
    tree.write("src/lib.rs", b"pub fn answer() {}\n");
    let stamp = tree.settle("src/lib.rs");
    let read = tree.root.read(Path::new("src/lib.rs"), &NoLease).unwrap();
    let expected: [u8; 32] = Sha256::digest(b"pub fn answer() {}\n").into();
    assert_eq!(read.digest(), &expected);
    assert_eq!(read.stamp(), &stamp);
    assert_eq!(read.exec_bits(), None);
    assert_eq!(read.lease(), LeaseProof::Unavailable);
    assert_eq!(
        read.lease().operational_reason(),
        Some("no read lease"),
        "a read with no lease is operational"
    );
}

#[test]
fn an_exec_read_gives_the_exec_bits_and_refuses_set_id() {
    let tree = Tree::new();
    tree.write("bin/tool", b"#!/bin/sh\n");
    fs::set_permissions(tree.path("bin/tool"), Permissions::from_mode(0o750)).unwrap();
    tree.settle("bin/tool");
    let read = tree
        .root
        .read_exec(Path::new("bin/tool"), &NoLease)
        .unwrap();
    assert_eq!(read.exec_bits(), Some(0o110));

    tree.write("bin/setuid", b"#!/bin/sh\n");
    fs::set_permissions(tree.path("bin/setuid"), Permissions::from_mode(0o4755)).unwrap();
    tree.settle("bin/setuid");
    assert_eq!(
        tree.root.read_exec(Path::new("bin/setuid"), &NoLease),
        Err(Refused::SetId)
    );
}

#[test]
fn a_read_follows_no_link_and_opens_only_regular_files() {
    let tree = Tree::new();
    tree.write("real/file", b"bytes");
    tree.link("alias", "real");
    tree.link("file-link", "real/file");
    tree.settle("real/file");
    assert_eq!(
        tree.root.read(Path::new("file-link"), &NoLease),
        Err(Refused::Kind(Kind::Link))
    );
    assert_eq!(
        tree.root.read(Path::new("alias/file"), &NoLease),
        Err(Refused::Errno(Errno::LOOP)),
        "a label never passes through a link"
    );
    assert_eq!(
        tree.root.read(Path::new("real"), &NoLease),
        Err(Refused::Kind(Kind::Directory))
    );
    for label in [
        "../x",
        "/etc/hostname",
        "real/./file",
        "real//file",
        "real/",
    ] {
        assert_eq!(
            tree.root.read(Path::new(label), &NoLease),
            Err(Refused::NotALabel),
            "{label}"
        );
    }
}

/// A `.env` FIFO, and two links that reach it. Every open in the crate is `O_PATH` or
/// non-blocking, so opening the FIFO would not hang a test: these check what each question
/// returns, and the crate's unit test that records every name handed to the kernel shows the name
/// is never looked up.
fn dotenv_fifo() -> Tree {
    let tree = Tree::new();
    let mode = Mode::RUSR | Mode::WUSR;
    mknodat(CWD, tree.path(".env"), FileType::Fifo, mode, 0).unwrap();
    tree.link("config", ".env");
    tree.link("nested", "config");
    tree
}

#[test]
fn a_dotenv_fifo_reached_through_a_link_is_refused() {
    let tree = dotenv_fifo();
    let resolution = tree.root.resolve(Path::new("nested"), LastLink::Follow);
    let why = Refused::Forbidden;
    let label = ".env".into();
    assert_eq!(resolution.end, End::Refused { label, why });
    assert_eq!(resolution.steps.len(), 2, "one LINK per hop before it");
    let read = |label: &str| tree.root.read(Path::new(label), &NoLease);
    assert_eq!(read(".env"), Err(Refused::Forbidden));
    assert_eq!(read("config"), Err(Refused::Kind(Kind::Link)));
}

#[test]
fn a_stat_pass_and_a_listing_refuse_or_only_name_a_dotenv_fifo() {
    let tree = dotenv_fifo();
    let stamps = stat_pass(&tree.root, &[".env", "config"], 2);
    assert_eq!(stamps[0], Err(Refused::Forbidden));
    assert_eq!(stamps[1].as_ref().map(|s| s.kind()), Ok(Kind::Link));
    tree.settle("");
    let listing = tree.root.list(Path::new("")).unwrap();
    assert!(
        listing.portable().iter().any(|(name, _)| *name == b".env"),
        "a listing names the FIFO without opening it"
    );
}

#[test]
fn a_fifo_with_an_ordinary_name_is_refused_without_blocking() {
    let tree = Tree::new();
    mknodat(CWD, tree.path("pipe"), FileType::Fifo, Mode::RUSR, 0).unwrap();
    assert_eq!(
        tree.root.read(Path::new("pipe"), &NoLease),
        Err(Refused::Kind(Kind::Fifo))
    );
}
