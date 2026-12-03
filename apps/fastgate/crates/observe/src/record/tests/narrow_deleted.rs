//! The narrow recorder on the pinned strace, for names that end in ` (deleted)`. strace 7.0
//! prints a descriptor whose file was removed as `3</d/w>(deleted)`, one whose real name ends in
//! ` (deleted)` as `3</d/snap (deleted)>`, and the working directory as the kernel names it,
//! which is the same for both.

use super::narrow::{find, narrow_log, narrow_result};
use crate::{Act, Base, Kernel, Unkeyable};
use std::fs;

/// A fixture folder by its real path, which is the name strace prints.
fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    (dir, canonical)
}

#[test]
fn a_real_relative_open_from_a_directory_marked_deleted_gives_no_log() {
    let (_dir, canonical) = fixture();
    let snap = canonical.join("snap (deleted)");
    fs::create_dir(&snap).expect("fixture directory");
    fs::write(snap.join("inner.txt"), "inner\n").expect("fixture file");
    fs::write(canonical.join("input.txt"), "input\n").expect("fixture file");
    let (output, named) = narrow_result(&snap, &["/usr/bin/cat", "inner.txt"]);
    assert_eq!(output.stdout, b"inner\n");
    let (output, removed) = narrow_result(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"mkdir("w") or die "mkdir"; chdir("w") or die "chdir"; rmdir("../w") or die "rmdir";
               open(my $f, "<", "../input.txt") or die "open"; print <$f>;"#,
        ],
    );
    assert_eq!(output.stdout, b"input\n");
    for log in [named, removed] {
        assert!(
            matches!(&log, Err(Unkeyable::UnsupportedOperation(why)) if why.contains("deleted")),
            "{log:?}"
        );
    }
}

#[test]
fn a_real_listing_of_a_directory_really_named_deleted_is_asked() {
    let (_dir, canonical) = fixture();
    let snap = canonical.join("snap (deleted)");
    fs::create_dir(&snap).expect("fixture directory");
    for name in ["a.txt", "b.txt"] {
        fs::write(snap.join(name), name).expect("fixture file");
    }
    let (output, log) = narrow_log(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"opendir(my $d, "snap (deleted)") or die "opendir";
               print join(",", sort grep { !/^\./ } readdir($d)), "\n";"#,
        ],
    );
    assert_eq!(output.stdout, b"a.txt,b.txt\n");
    let open = find(&log, "openat", "snap (deleted)");
    assert_eq!(open.kernel, Some(Kernel::Path(snap.clone())));
    // The listing is the only question that keys the directory's names.
    let listed = log
        .questions()
        .iter()
        .any(|q| q.act == Act::List && q.base == Base::Descriptor(snap.clone()));
    assert!(listed, "{:#?}", log.questions());
}

#[test]
fn a_real_listing_of_a_removed_directory_asks_nothing() {
    let (_dir, canonical) = fixture();
    let (_, log) = narrow_log(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"mkdir("gone") or die "mkdir"; opendir(my $d, "gone") or die "opendir";
               rmdir("gone") or die "rmdir"; my @names = readdir($d);"#,
        ],
    );
    let lists: Vec<_> = log
        .questions()
        .iter()
        .filter(|q| q.act == Act::List)
        .collect();
    assert!(lists.is_empty(), "{lists:#?}");
}

#[test]
fn a_real_exec_of_a_removed_file_refuses_the_log() {
    let (_dir, canonical) = fixture();
    // The run copies perl, removes the copy and runs it through its descriptor.
    let (output, log) = narrow_result(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"use Fcntl; require "syscall.ph";
               open(my $in, "<:raw", $^X) or die "read: $!";
               my $bytes = do { local $/; <$in> };
               sysopen(my $out, "tool", O_WRONLY|O_CREAT|O_EXCL, 0755) or die "create: $!";
               print $out $bytes; close($out) or die "close: $!";
               open(my $tool, "<", "tool") or die "open: $!"; unlink("tool") or die "unlink: $!";
               my @argv = ("perl", "-e", "print qq(ran\n)"); my $empty = "";
               my $argv = pack("p4", @argv, undef); my $envp = pack("p", undef);
               syscall(&SYS_execveat, fileno($tool), $empty, $argv, $envp, 0x1000);
               die "execveat: $!";"#,
        ],
    );
    assert_eq!(output.stdout, b"ran\n");
    assert_eq!(
        log,
        Err(Unkeyable::UnsupportedOperation(
            "an exec of a file with no name".into()
        ))
    );
}
