//! Where a narrow question starts when the stream leaves room for doubt: a removed directory,
//! a name that really ends in ` (deleted)`, a working directory move read out of stream order,
//! and the `/dev` links into a process's own descriptors.
//!
//! strace 7.0 prints a descriptor whose file has no name left as `5</d/w>(deleted)`, and one
//! whose real name ends in ` (deleted)` as `5</d/w (deleted)>`. It prints the working
//! directory of `AT_FDCWD` as the kernel names it, which is `</d/w (deleted)>` for both.

use super::narrow::{asked, refusal, unsupported};
use super::*;

#[test]
fn a_path_from_a_removed_directory_gives_no_log() {
    for events in [
        "1 openat(AT_FDCWD</d/snap (deleted)>, \"inner.txt\", O_RDONLY|O_CLOEXEC) = 3</d/snap (deleted)/inner.txt>\n",
        "1 openat(AT_FDCWD</d/w (deleted)>, \"../input.txt\", O_RDONLY) = 3</d/input.txt>\n",
        // The working directory itself: removed, or a real directory that must be asked about.
        "1 newfstatat(AT_FDCWD</d/w (deleted)>, \"\", 0x1, AT_EMPTY_PATH) = 0\n",
        // `..` still leaves a removed directory.
        "1 openat(5</d/w>(deleted), \"../input.txt\", O_RDONLY) = 3</d/input.txt>\n",
        "1 statx(5</d/w>(deleted), \"x\", AT_STATX_SYNC_AS_STAT, STATX_ALL, 0x1) = -1 ENOENT (No such file or directory)\n",
    ] {
        assert!(
            matches!(refusal(events), Unkeyable::UnsupportedOperation(why) if why.contains("deleted")),
            "{events}"
        );
    }
}

#[test]
fn a_descriptor_really_named_deleted_is_asked_about_by_its_name() {
    let snap = PathBuf::from("/d/snap (deleted)");
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</d>, \"snap (deleted)\", O_RDONLY|O_DIRECTORY) = 5</d/snap (deleted)>\n",
        "1 getdents64(5</d/snap (deleted)>, 0x1 /* 4 entries */, 32768) = 112\n",
        "1 openat(5</d/snap (deleted)>, \"a.txt\", O_RDONLY) = 6</d/snap (deleted)/a.txt>\n",
        "1 openat(AT_FDCWD</d>, \"/proc/self/fd/5\", O_RDONLY) = 8</d/snap (deleted)>\n",
        "1 execveat(7</d/x (deleted)>, \"\", [\"x\"], 0x1 /* 0 vars */, AT_EMPTY_PATH) = 0\n",
    ));
    assert_eq!(questions[0].kernel, Some(Kernel::Path(snap.clone())));
    let placed: Vec<_> = questions[1..]
        .iter()
        .map(|q| (q.act, &q.base, q.path.as_path()))
        .collect();
    assert_eq!(
        placed,
        [
            (Act::List, &Base::Descriptor(snap.clone()), Path::new("")),
            (
                Act::Open,
                &Base::Descriptor(snap.clone()),
                Path::new("a.txt")
            ),
            (Act::Open, &Base::Root, snap.as_path()),
            (
                Act::Exec,
                &Base::Descriptor("/d/x (deleted)".into()),
                Path::new("")
            ),
        ]
    );
}

#[test]
fn a_call_on_a_removed_descriptor_itself_asks_nothing_but_an_exec_of_one_refuses() {
    let questions = asked(concat!(
        "1 getdents64(5</d/w>(deleted), 0x1 /* 0 entries */, 32768) = 0\n",
        "1 newfstatat(5</d/w>(deleted), \"\", 0x1, AT_EMPTY_PATH) = 0\n",
        "1 ftruncate(7</memfd:x>(deleted), 4) = 0\n",
        "1 openat(AT_FDCWD</d>, \"/proc/self/fd/7\", O_RDONLY) = 8</memfd:x>(deleted)\n",
    ));
    assert!(questions.is_empty(), "{questions:#?}");
    // The kernel reads the file's first bytes for its interpreter, and a walk cannot.
    for events in [
        "1 execveat(5</d/tool>(deleted), \"\", [\"tool\"], 0x1 /* 0 vars */, AT_EMPTY_PATH) = 0\n",
        "1 execveat(7</memfd:x>(deleted), \"\", [\"x\"], 0x1 /* 0 vars */, AT_EMPTY_PATH) = -1 ENOEXEC (Exec format error)\n",
        "1 execveat(1<pipe:[9]>, \"\", [\"x\"], 0x1 /* 0 vars */, AT_EMPTY_PATH) = -1 EACCES (Permission denied)\n",
    ] {
        assert_eq!(
            refusal(events),
            unsupported("an exec of a file with no name"),
            "{events}"
        );
    }
}

#[test]
fn a_working_directory_move_read_out_of_stream_order_gives_no_log() {
    // Thread 3's first lines are held until its parent's clone returns, so they are read after
    // thread 2's later ones.
    let threads = concat!(
        "1 clone(child_stack=0x1, flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_THREAD) = 2\n",
        "1 clone(child_stack=0x1, flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_THREAD <unfinished ...>\n",
    );
    let end = "1 <... clone resumed>) = 3\n3 +++ exited with 0 +++\n2 +++ exited with 0 +++\n";
    for (held, later) in [
        ("3 chdir(\"/w\") = 0\n", "2 mkdir(\"x\", 0755) = 0\n"),
        ("3 chdir(\"/w\") = 0\n", "2 chdir(\"rel\") = 0\n"),
        ("3 mkdir(\"x\", 0755) = 0\n", "2 chdir(\"/w\") = 0\n"),
    ] {
        let events = format!("{threads}{held}{later}{end}");
        assert!(
            matches!(refusal(&events), Unkeyable::UnsupportedOperation(why) if why.contains("working directory")),
            "{events}"
        );
    }
    // In stream order the move is placed where it happened.
    let questions = asked(&format!(
        "{threads}3 chdir(\"/w\") = 0\n\
         1 <... clone resumed>) = 3\n\
         2 mkdir(\"x\", 0755) = 0\n\
         3 +++ exited with 0 +++\n\
         2 +++ exited with 0 +++\n"
    ));
    let mkdir = questions.iter().find(|q| q.call == "mkdir").expect("mkdir");
    assert_eq!(mkdir.base, Base::Cwd("/w".into()));
}

#[test]
fn a_dev_link_into_a_processs_own_descriptors_is_placed_like_its_proc_link() {
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</p>, \"a.ts\", O_RDONLY) = 3</p/a.ts>\n",
        "1 openat(AT_FDCWD</p>, \"/dev/fd/3\", O_RDONLY) = 4</p/a.ts>\n",
        "1 openat(AT_FDCWD</dev>, \"stdin\", O_RDONLY) = 5</dev/null<char 1:3>>\n",
        "1 openat(AT_FDCWD</p>, \"/dev/stdout\", O_WRONLY|O_CREAT|O_TRUNC, 0666) = 6<pipe:[9]>\n",
        "1 readlink(\"/dev/fd/3\", \"\"..., 4096) = 7\n",
        "1 lstat(\"/dev/stderr\", 0x1) = 0\n",
    ));
    let named: Vec<_> = questions
        .iter()
        .map(|q| (&q.base, q.path.as_path()))
        .collect();
    assert_eq!(
        named,
        [
            (&Base::Cwd("/p".into()), Path::new("a.ts")),
            (&Base::Root, Path::new("/p/a.ts")),
            (&Base::Root, Path::new("/dev/null")),
            // The link in /dev itself is the same for every process.
            (&Base::Root, Path::new("/dev/stderr")),
        ]
    );
    for events in [
        "1 newfstatat(AT_FDCWD</p>, \"/dev/fd/5\", 0x1, 0) = 0\n",
        "1 stat(\"/dev/stdin\", 0x1) = 0\n",
        "1 access(\"/dev/fd/3/x\", F_OK) = -1 ENOTDIR (Not a directory)\n",
    ] {
        assert_eq!(
            refusal(events),
            unsupported("a /proc link the log cannot place"),
            "{events}"
        );
    }
}
