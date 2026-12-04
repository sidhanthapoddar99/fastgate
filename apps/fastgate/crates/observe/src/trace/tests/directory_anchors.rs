use super::narrow::{log, refusal};
use super::{Act, Base, Kernel, Path, QuestionLog, Unkeyable};

const OPEN: &str =
    "1 openat(AT_FDCWD</p>, \"/p/anchor\", O_RDONLY|O_DIRECTORY|O_CLOEXEC) = 3</p/anchor>\n";
const OTHER: &str = "1 openat(AT_FDCWD</p>, \"/p/other\", O_RDONLY|O_DIRECTORY) = 4</p/other>\n";

fn anchor(log: &QuestionLog, path: &str) -> bool {
    let question = log
        .questions()
        .iter()
        .find(|q| matches!(&q.kernel, Some(Kernel::Path(name)) if name == Path::new(path)))
        .unwrap();
    log.is_directory_anchor(question.order)
}

#[test]
fn a_directory_anchor_keeps_later_descriptor_relative_input_questions() {
    let events = format!(
        "{OPEN}1 openat(3</p/anchor>, \"input\", O_RDONLY) = 4</p/anchor/input>\n1 statx(3</p/anchor>, \"metadata\", 0, STATX_ALL, 0x1) = 0\n"
    );
    let log = log(&events);
    assert!(anchor(&log, "/p/anchor"));
    assert!(log.questions().iter().any(|q| {
        q.act == Act::Open
            && q.base == Base::Descriptor("/p/anchor".into())
            && q.path == Path::new("input")
    }));
    assert!(log.questions().iter().any(|q| {
        q.act == Act::Stat
            && q.base == Base::Descriptor("/p/anchor".into())
            && q.path == Path::new("metadata")
    }));
}

#[test]
fn a_getdents_in_another_process_keeps_the_directory_open_ordinary() {
    let events = format!(
        "{OPEN}{OTHER}1 fork() = 2\n2 getdents64(7</p/other>, 0x1 /* 0 entries */, 32768) = 0\n2 +++ exited with 0 +++\n"
    );
    let log = log(&events);
    assert!(anchor(&log, "/p/anchor"));
    assert!(!anchor(&log, "/p/other"));
    assert!(log.questions().iter().any(|q| q.act == Act::List));
}

#[test]
fn descriptor_metadata_and_fchdir_keep_the_directory_open_ordinary() {
    for stronger_use in [
        "1 fstat(8</p/other>, 0x1) = 0\n",
        "1 newfstatat(4</p/other>, \"\", 0x1, AT_EMPTY_PATH) = 0\n",
        "1 fchdir(4</p/other>) = 0\n1 open(\"input\", O_RDONLY) = 5</p/other/input>\n",
    ] {
        let log = log(&format!("{OPEN}{OTHER}{stronger_use}"));
        assert!(anchor(&log, "/p/anchor"));
        assert!(!anchor(&log, "/p/other"));
    }
}

#[test]
fn an_unnamed_or_relocated_directory_handle_cannot_prove_anchor_use() {
    for stronger_use in [
        "1 fstat(8, 0x1) = 0\n",
        "1 rename(\"/p/anchor\", \"/p/new\") = 0\n1 fstat(3</p/new>, 0x1) = 0\n",
    ] {
        let log = log(&format!("{OPEN}{stronger_use}"));
        assert!(!anchor(&log, "/p/anchor"));
    }
}

#[test]
fn a_directory_anchor_cannot_admit_descriptor_filesystem_queries() {
    let events = format!("{OPEN}1 fstatfs(3</p/anchor>, 0x1) = 0\n");
    assert_eq!(
        refusal(&events),
        Unkeyable::UnsupportedOperation("a descriptor filesystem query".into())
    );
}

#[test]
fn metadata_and_lock_uses_remain_ordinary_descriptor_questions() {
    for (stronger_use, act) in [
        (
            "1 fgetxattr(7</p/anchor>, \"user.example\", NULL, 0) = -1 ENODATA (No data available)\n",
            Act::Attributes,
        ),
        ("1 flistxattr(7</p/anchor>, NULL, 0) = 0\n", Act::Attributes),
        ("1 flock(7</p/anchor>, LOCK_EX|LOCK_NB) = 0\n", Act::Change),
    ] {
        for flags in ["O_RDONLY|O_DIRECTORY", "O_RDONLY", "O_PATH|O_DIRECTORY"] {
            let log = log(&format!(
                "1 openat(AT_FDCWD</p>, \"/p/anchor\", {flags}) = 3</p/anchor>\n{stronger_use}"
            ));
            assert!(!anchor(&log, "/p/anchor"));
            assert!(
                log.questions()
                    .iter()
                    .any(|q| { q.act == act && q.base == Base::Descriptor("/p/anchor".into()) })
            );
        }
    }
}

#[test]
fn metadata_only_or_owner_dependent_open_flags_keep_ordinary_proof() {
    for flags in ["O_RDONLY|O_NOATIME", "O_RDONLY|O_NOFOLLOW", "O_PATH"] {
        let events =
            format!("1 openat(AT_FDCWD</p>, \"/p/anchor\", {flags}|O_DIRECTORY) = 3</p/anchor>\n");
        assert!(!anchor(&log(&events), "/p/anchor"));
    }
    let events =
        "1 openat(AT_FDCWD</p>, \"/p/anchor\", O_RDONLY|O_DIRECTORY|O_LARGEFILE) = 3</p/anchor>\n";
    assert!(anchor(&log(events), "/p/anchor"));
}
