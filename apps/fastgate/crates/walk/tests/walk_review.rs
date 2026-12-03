//! Regressions for outcomes that the walk may use only when it can reproduce them.

use crate::walk::{asked, fixture};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{AccessMode, Ask, Root};
use fastgate_walk::{Certified, Refusal, Roots, Walked, walk};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

fn question(order: u64, path: &Path, act: Act, call: &'static str) -> Question {
    Question {
        order,
        pid: 1,
        call,
        act,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}

fn open(order: u64, path: &Path, flags: &str) -> Question {
    let mut open = question(order, path, Act::Open, "openat");
    open.flags = flags.to_owned();
    open.kernel = Some(Kernel::Path(path.to_owned()));
    open
}

fn replay(
    roots: &Roots,
    questions: Vec<Question>,
    outputs: Vec<Question>,
) -> Result<Walked, Refusal> {
    let checkout = roots.checkout();
    let log = QuestionLog::from_parts(checkout.into(), checkout.into(), questions, outputs, 0);
    walk(
        &[log],
        roots,
        Certified {
            portable: true,
            stable_paths: true,
        },
    )
}

#[test]
fn access_questions_record_existence_and_permission_probes() {
    let temp = fixture();
    let path = temp.path().join("script");
    fs::write(&path, b"#!/bin/sh\n").unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    fs::set_permissions(&path, mode).unwrap();
    let roots = Roots::new(temp.path()).unwrap();
    for (flags, ask) in [
        ("F_OK", Ask::EXISTS),
        ("R_OK", Ask::access(AccessMode::READ)),
        ("W_OK", Ask::access(AccessMode::WRITE)),
        ("X_OK", Ask::access(AccessMode::EXECUTE)),
        ("R_OK|X_OK", Ask::access(AccessMode::from_bits(5).unwrap())),
    ] {
        let mut probe = question(1, &path, Act::Stat, "access");
        probe.flags = flags.to_owned();
        let walked = replay(&roots, vec![probe], Vec::new())
            .unwrap_or_else(|error| panic!("{flags}: {error}"));
        asked(walked.shape(), Root::Checkout, b"script", ask);
    }
}

#[test]
fn a_fifo_open_does_not_bind_the_bytes_seen_by_the_reader() {
    let temp = fixture();
    let checkout = temp.path();
    let pipe = checkout.join("pipe");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    let roots = Roots::new(checkout).unwrap();
    assert!(replay(&roots, vec![open(1, &pipe, "O_RDONLY")], Vec::new()).is_err());
}

#[test]
fn a_fifo_path_only_open_cannot_publish_a_pass() {
    let temp = fixture();
    let checkout = temp.path();
    let pipe = checkout.join("pipe");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    let roots = Roots::new(checkout).unwrap();
    assert!(replay(&roots, vec![open(1, &pipe, "O_PATH")], Vec::new()).is_err());
}

#[test]
fn pseudo_host_reads_and_missing_probes_get_host_labels() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let proc = Path::new("/proc/filesystems");
    let missing = Path::new("/sys/devices/system/node/node4294967295");
    let mut probe = question(2, missing, Act::Stat, "access");
    probe.outcome = Outcome::Error("ENOENT".into());
    let result = replay(&roots, vec![open(1, proc, "O_RDONLY"), probe], Vec::new()).unwrap();
    asked(result.shape(), Root::Host, b"proc/filesystems", Ask::READ);
    asked(
        result.shape(),
        Root::Host,
        b"sys/devices/system/node/node4294967295",
        Ask::EXISTS,
    );
    assert_eq!(
        result.lane().projection(),
        fastgate_tree::Projection::Portable
    );
    assert!(!result.lane().is_strict());
}

#[test]
fn pseudo_host_mismatches_and_writes_are_refused() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let proc = Path::new("/proc/filesystems");
    let mut mismatch = open(1, proc, "O_RDONLY");
    mismatch.outcome = Outcome::Error("ENOENT".into());
    mismatch.kernel = None;
    assert!(replay(&roots, vec![mismatch], Vec::new()).is_err());
    assert!(replay(&roots, vec![open(1, proc, "O_RDWR")], Vec::new()).is_err());
}

#[test]
fn a_fifos_kind_alone_does_not_reproduce_enxio() {
    let temp = fixture();
    let checkout = temp.path();
    let pipe = checkout.join("pipe");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    let mut open = open(1, &pipe, "O_WRONLY|O_NONBLOCK");
    open.outcome = Outcome::Error("ENXIO".into());
    open.kernel = None;
    let roots = Roots::new(checkout).unwrap();
    assert!(replay(&roots, vec![open], Vec::new()).is_err());
}

#[test]
fn making_a_directory_does_not_prove_that_every_file_below_it_is_an_output() {
    let temp = fixture();
    let checkout = temp.path();
    let scratch = checkout.join("scratch");
    let created = scratch.join("created");
    let child = created.join("child");
    let input = checkout.join("input");
    fs::create_dir_all(&created).unwrap();
    fs::write(&child, b"may come from another process").unwrap();
    fs::write(&input, b"input").unwrap();
    let roots = Roots::new(checkout)
        .unwrap()
        .with_artifacts("cargo", &scratch)
        .unwrap();
    let mut mkdir = question(1, &created, Act::Change, "mkdir");
    mkdir.follow = Follow::NoFollow;
    let questions = vec![
        mkdir,
        open(2, &child, "O_RDONLY"),
        open(3, &input, "O_RDONLY"),
    ];
    let walked = replay(&roots, questions, Vec::new()).unwrap();
    asked(
        walked.shape(),
        Root::artifact("cargo").unwrap(),
        b"created/child",
        Ask::READ,
    );
}

#[test]
fn a_failed_scratch_mutation_has_to_reproduce_its_errno() {
    let temp = fixture();
    let checkout = temp.path();
    let scratch = checkout.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let child = scratch.join("existing");
    let input = checkout.join("input");
    fs::write(&child, b"before").unwrap();
    fs::write(&input, b"input").unwrap();
    let roots = Roots::new(checkout)
        .unwrap()
        .with_artifacts("cargo", &scratch)
        .unwrap();
    let mut failed = question(1, &child, Act::Change, "ftruncate");
    failed.base = Base::Descriptor(child);
    failed.path.clear();
    failed.outcome = Outcome::Error("EBADF".into());
    assert!(
        replay(
            &roots,
            vec![failed, open(2, &input, "O_RDONLY")],
            Vec::new()
        )
        .is_err()
    );
}

#[test]
fn a_script_with_no_execute_bit_cannot_reproduce_successful_exec() {
    let temp = fixture();
    let checkout = temp.path();
    let path = checkout.join("script");
    fs::write(&path, b"#!/bin/dash\n").unwrap();
    let roots = Roots::new(checkout).unwrap();
    assert!(
        replay(
            &roots,
            vec![question(1, &path, Act::Exec, "execve")],
            Vec::new()
        )
        .is_err()
    );
}

#[test]
fn a_successful_permission_probe_requires_the_permission_it_checked() {
    let temp = fixture();
    let checkout = temp.path();
    let path = checkout.join("file");
    fs::write(&path, b"file").unwrap();
    let mut access = question(1, &path, Act::Stat, "access");
    access.flags = "X_OK".into();
    let roots = Roots::new(checkout).unwrap();
    assert!(replay(&roots, vec![access.clone()], Vec::new()).is_err());
    access.outcome = Outcome::Error("EACCES".into());
    let walked = replay(&roots, vec![access], Vec::new()).unwrap();
    asked(
        walked.shape(),
        Root::Checkout,
        b"file",
        Ask::access(AccessMode::EXECUTE),
    );
}

#[test]
fn an_output_through_a_forbidden_parent_hop_gives_no_record() {
    let temp = fixture();
    let checkout = temp.path();
    let scratch = checkout.join("scratch");
    let forbidden = checkout.join(".env");
    fs::create_dir(&scratch).unwrap();
    fs::create_dir(&forbidden).unwrap();
    symlink(&forbidden, scratch.join("alias")).unwrap();
    let input = checkout.join("input");
    fs::write(&input, b"input").unwrap();
    let roots = Roots::new(checkout)
        .unwrap()
        .with_artifacts("cargo", &scratch)
        .unwrap();
    let mut output = open(
        1,
        &scratch.join("alias/../scratch/output"),
        "O_CREAT|O_EXCL|O_WRONLY",
    );
    output.kernel = Some(Kernel::Path(scratch.join("output")));
    let result = replay(&roots, vec![open(2, &input, "O_RDONLY")], vec![output]);
    assert!(
        matches!(result, Err(Refusal::Forbidden { .. })),
        "{result:?}"
    );
}

#[test]
fn a_label_from_another_shape_has_no_observation_of_its_own() {
    let temp = fixture();
    let checkout = temp.path();
    let first = checkout.join("a");
    let second = checkout.join("b");
    fs::write(&first, b"a").unwrap();
    fs::write(&second, b"b").unwrap();
    let roots = Roots::new(checkout).unwrap();
    let narrow = replay(&roots, vec![open(1, &first, "O_RDONLY")], Vec::new()).unwrap();
    let wide = replay(
        &roots,
        vec![open(1, &first, "O_RDONLY"), open(2, &second, "O_RDONLY")],
        Vec::new(),
    )
    .unwrap();
    let foreign = asked(wide.shape(), Root::Checkout, b"b", Ask::READ);
    assert!(narrow.seen(&wide.shape().label(foreign)).is_none());
}

#[test]
fn lookup_without_opening_a_fifo_only_binds_metadata() {
    let temp = fixture();
    let checkout = temp.path();
    let pipe = checkout.join("pipe");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    let roots = Roots::new(checkout).unwrap();
    let lookup = question(1, &pipe, Act::Stat, "newfstatat");
    let walked = replay(&roots, vec![lookup], Vec::new()).unwrap();
    let id = asked(walked.shape(), Root::Checkout, b"pipe", Ask::STAT);
    assert!(!walked.shape().ask(id).contains(Ask::READ));
}

#[test]
fn a_readable_script_cannot_execute_an_interpreter_with_no_execute_bit() {
    use std::os::unix::fs::PermissionsExt;

    let temp = fixture();
    let checkout = temp.path();
    let main = checkout.join("script");
    let interpreter = checkout.join("interpreter");
    fs::write(&interpreter, b"#!/bin/dash\n").unwrap();
    fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&main, format!("#!{}\n", interpreter.display())).unwrap();
    fs::set_permissions(&main, fs::Permissions::from_mode(0o755)).unwrap();
    let roots = Roots::new(checkout).unwrap();
    assert!(matches!(
        replay(&roots, vec![question(1, &main, Act::Exec, "execve")], Vec::new()),
        Err(Refusal::Interpreter { path, .. }) if path == interpreter
    ));
}

#[test]
fn the_linux_null_device_is_safe_as_an_output_sink() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let null = Path::new("/dev/null");
    let walked = replay(&roots, vec![open(1, null, "O_WRONLY")], Vec::new()).unwrap();
    asked(walked.shape(), Root::Host, b"dev/null", Ask::READ);
}

#[test]
fn a_terminal_temp_chdir_keeps_the_full_directory_question() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let chdir = question(1, Path::new("/tmp"), Act::Chdir, "chdir");
    let walked = replay(&roots, vec![chdir], Vec::new()).unwrap();
    asked(walked.shape(), Root::Host, b"tmp", Ask::ENTER | Ask::EXISTS);
}

#[test]
fn a_missing_child_keeps_the_full_shared_parent_question() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let path = Path::new("/tmp").join(temp.path().file_name().unwrap());
    let mut missing = question(1, &path, Act::Stat, "newfstatat");
    missing.outcome = Outcome::Error("ENOENT".into());
    let walked = replay(&roots, vec![missing], Vec::new()).unwrap();
    asked(walked.shape(), Root::Host, b"tmp", Ask::ENTER | Ask::EXISTS);
}

#[test]
fn a_direct_creation_keeps_the_shared_temp_namespace_question() {
    let temp = fixture();
    let roots = Roots::new(temp.path()).unwrap();
    let path = Path::new("/tmp").join(temp.path().file_name().unwrap());
    let output = open(1, &path, "O_WRONLY|O_CREAT|O_EXCL");
    let walked = replay(&roots, vec![output], Vec::new()).unwrap();
    asked(walked.shape(), Root::Host, b"tmp", Ask::ENTER | Ask::EXISTS);
}
