use crate::walk::{asked, fixture};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Root};
use fastgate_walk::{Certified, Refusal, Roots, Walked, walk};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

struct Case {
    fixture: TempDir,
    checkout: PathBuf,
    scratch: PathBuf,
}

impl Case {
    fn new() -> Self {
        let fixture = fixture();
        let checkout = fixture.path().join("checkout");
        let scratch = fixture.path().join("lease/scratch");
        fs::create_dir(&checkout).unwrap();
        fs::create_dir_all(&scratch).unwrap();
        fs::write(checkout.join("input"), "fixture\n").unwrap();
        fs::write(checkout.join("common"), "ordinary input\n").unwrap();
        Self {
            fixture,
            checkout,
            scratch,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.scratch.join(name)
    }

    fn log(&self, questions: Vec<Question>, outputs: Vec<Question>) -> QuestionLog {
        let common = self.checkout.join("common");
        let questions = std::iter::once(open(0, common.clone(), common, "O_RDONLY"))
            .chain(questions)
            .collect();
        QuestionLog::from_parts(
            self.checkout.clone(),
            self.checkout.clone(),
            questions,
            outputs,
            0,
        )
    }

    fn replay(&self, log: QuestionLog) -> Result<Walked, Refusal> {
        walk(
            &[log],
            &Roots::new(&self.checkout).unwrap(),
            Certified::default(),
        )
    }
}

fn change(order: u64, call: &'static str, path: PathBuf) -> Question {
    Question {
        order,
        pid: 1,
        call,
        act: Act::Change,
        base: Base::Root,
        path,
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}

fn open(order: u64, path: PathBuf, kernel: PathBuf, flags: &str) -> Question {
    Question {
        act: Act::Open,
        follow: Follow::Follow,
        flags: flags.into(),
        kernel: Some(Kernel::Path(kernel)),
        ..change(order, "openat", path)
    }
}

#[test]
fn nested_generated_files_can_be_gone_before_the_walk() {
    let case = Case::new();
    let path = case.path("local/record");
    let events = vec![
        change(1, "mkdir", case.path("local")),
        open(2, path.clone(), path.clone(), "O_WRONLY|O_CREAT|O_CLOEXEC"),
        open(3, path.clone(), path.clone(), "O_RDONLY"),
        change(4, "unlink", path),
        change(5, "rmdir", case.path("local")),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    );
    let walked = case.replay(log).unwrap();
    let ordinary = case.replay(case.log(vec![], vec![])).unwrap();
    assert_eq!(walked.shape(), ordinary.shape());
}

#[test]
fn a_deleted_generated_symlink_keeps_checkout_reads_and_execs_as_inputs() {
    let case = Case::new();
    let program = case.checkout.join("program");
    fs::write(&program, "#!/bin/dash\nexit 0\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let alias = case.path("mirror");
    let events = vec![
        change(1, "symlink", alias.clone()),
        open(
            2,
            alias.join("input"),
            case.checkout.join("input"),
            "O_RDONLY",
        ),
        Question {
            act: Act::Exec,
            follow: Follow::Follow,
            ..change(3, "execve", alias.join("program"))
        },
        change(4, "unlink", alias),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        [(1, case.checkout.clone())].into(),
        Default::default(),
    );
    let walked = case.replay(log).unwrap();
    asked(walked.shape(), Root::Checkout, b"input", Ask::READ);
    asked(walked.shape(), Root::Checkout, b"program", Ask::EXEC);
}

#[test]
fn a_retained_scratch_file_requires_its_traced_creation() {
    let case = Case::new();
    let path = case.path("foreign");
    fs::write(&path, "fixture\n").unwrap();
    let events = vec![open(3, path.clone(), path, "O_RDONLY")];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn an_exclusive_creation_may_be_read_or_removed_only_with_private_root_evidence() {
    let case = Case::new();
    let path = case.path("sub/record");
    let events = vec![
        change(1, "mkdir", case.path("sub")),
        open(3, path.clone(), path.clone(), "O_RDONLY"),
        change(4, "unlink", path.clone()),
        change(5, "rmdir", case.path("sub")),
    ];
    let log = case.log(
        events,
        vec![open(2, path.clone(), path, "O_WRONLY|O_CREAT|O_EXCL")],
    );
    assert!(case.replay(log.clone()).is_err());
    let log =
        log.with_scratch_evidence(case.scratch.clone(), Default::default(), Default::default());
    assert!(case.replay(log).is_ok());
}

#[test]
fn a_rename_from_outside_private_scratch_refuses() {
    rejects_import("rename");
}

#[test]
fn a_hard_link_from_outside_private_scratch_refuses() {
    rejects_import("link");
}

fn rejects_import(call: &'static str) {
    let case = Case::new();
    let events = vec![
        change(1, call, case.checkout.join("input")),
        change(1, call, case.path("incoming")),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn a_scratch_symlink_must_match_the_kernel_open_path() {
    let case = Case::new();
    let alias = case.path("alias");
    let events = vec![
        change(2, "symlink", alias.clone()),
        open(3, alias, case.checkout.join("different"), "O_RDONLY"),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        [(2, case.checkout.join("input"))].into(),
        Default::default(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn a_scratch_symlink_cannot_hide_a_forbidden_target_name() {
    let case = Case::new();
    let events = vec![change(1, "symlink", case.path("alias"))];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        [(1, Path::new(".env").to_owned())].into(),
        Default::default(),
    );
    assert!(matches!(case.replay(log), Err(Refusal::Forbidden { .. })));
}

#[test]
fn a_scratch_lookup_overlapping_creation_has_no_order_proof() {
    let case = Case::new();
    let path = case.path("local");
    let events = vec![
        open(4, path.clone(), path.clone(), "O_WRONLY|O_CREAT|O_EXCL"),
        open(5, path.clone(), path, "O_RDONLY"),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        [(5, 3)].into(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn a_retained_file_created_in_scratch_is_not_an_input() {
    let case = Case::new();
    let path = case.path("retained");
    fs::write(&path, "generated\n").unwrap();
    let read = open(3, path.clone(), path.clone(), "O_RDONLY");
    let made = open(1, path.clone(), path, "O_WRONLY|O_CREAT|O_EXCL");
    let log = case.log(vec![read], vec![made]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    );
    let walked = case.replay(log).unwrap();
    let ordinary = case.replay(case.log(vec![], vec![])).unwrap();
    assert_eq!(walked.shape(), ordinary.shape());
}

#[test]
fn a_scratch_mutation_overlapping_an_earlier_lookup_cannot_change_its_subject() {
    let case = Case::new();
    let path = case.path("local");
    let events = vec![
        open(2, path.clone(), path.clone(), "O_WRONLY|O_CREAT|O_EXCL"),
        open(5, path.clone(), path.clone(), "O_RDONLY"),
        change(6, "unlink", path),
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        [(6, 4)].into(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn a_nonexclusive_open_for_reading_cannot_supply_creation_proof() {
    let case = Case::new();
    let path = case.path("maybe-foreign");
    let events = vec![open(1, path.clone(), path, "O_RDWR|O_CREAT")];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    );
    assert!(case.replay(log).is_err());
}

#[test]
fn only_metadata_on_the_exact_lease_control_directory_is_disposable() {
    let case = Case::new();
    let parent = case.scratch.parent().unwrap();
    fs::remove_dir_all(parent).unwrap();
    let replay = |query| {
        let log = case.log(vec![query], vec![]).with_scratch_evidence(
            case.scratch.clone(),
            Default::default(),
            Default::default(),
        );
        case.replay(log)
    };
    let stat = Question {
        act: Act::Stat,
        follow: Follow::Follow,
        ..change(1, "statx", parent.to_owned())
    };
    let walked = replay(stat.clone()).unwrap();
    let ordinary = case.replay(case.log(vec![], vec![])).unwrap();
    assert_eq!(walked.shape(), ordinary.shape());
    assert!(
        replay(Question {
            path: parent.join("sibling"),
            ..stat.clone()
        })
        .is_err()
    );
    assert!(
        replay(Question {
            call: "access",
            flags: "F_OK".into(),
            ..stat.clone()
        })
        .is_err()
    );
    assert!(
        replay(Question {
            act: Act::List,
            call: "getdents64",
            ..stat
        })
        .is_err()
    );
}

#[test]
fn a_listing_cannot_overlap_a_direct_child_creation_in_either_order() {
    let case = Case::new();
    for (list_end, create_end) in [(4, 5), (5, 4)] {
        let list = Question {
            act: Act::List,
            ..change(list_end, "getdents64", case.scratch.clone())
        };
        let create = change(create_end, "mkdir", case.path("child"));
        let log = case.log(vec![list, create], vec![]).with_scratch_evidence(
            case.scratch.clone(),
            Default::default(),
            [(5, 3)].into(),
        );
        assert!(case.replay(log).is_err());
    }
}

#[test]
fn a_generated_symlink_cannot_become_an_unverified_cwd() {
    let case = Case::new();
    let alias = case.path("alias");
    let events = vec![
        change(1, "symlink", alias.clone()),
        Question {
            act: Act::Chdir,
            follow: Follow::Follow,
            ..change(2, "chdir", alias)
        },
    ];
    let log = case.log(events, vec![]).with_scratch_evidence(
        case.scratch.clone(),
        [(1, case.checkout.clone())].into(),
        Default::default(),
    );
    assert!(case.replay(log).is_err());
}

fn stat_lease_fixture(case: &Case, questions: Vec<Question>) -> QuestionLog {
    case.log(questions, vec![]).with_scratch_evidence(
        PathBuf::from("/tmp/.fastgate-walk-fixture/run-test/data"),
        Default::default(),
        Default::default(),
    )
}

fn tmp_stat() -> Question {
    Question {
        act: Act::Stat,
        follow: Follow::Follow,
        ..change(1, "statx", "/tmp".into())
    }
}

#[test]
fn explicit_stat_of_a_verified_lease_ancestor_has_its_own_question() {
    let case = Case::new();
    let walked = case
        .replay(stat_lease_fixture(&case, vec![tmp_stat()]))
        .unwrap();
    asked(walked.shape(), Root::Host, b"tmp", Ask::LEASE_ANCESTOR_STAT);
}

#[test]
fn lease_ancestor_identity_does_not_cover_a_sibling_stat() {
    let case = Case::new();
    let sibling = Question {
        path: "/tmp/.fastgate-walk-fixture/run-test/sibling".into(),
        ..tmp_stat()
    };
    assert!(
        case.replay(stat_lease_fixture(&case, vec![sibling]))
            .is_err()
    );
}

#[test]
fn listing_shared_tmp_is_not_a_lease_ancestor_question() {
    let case = Case::new();
    let list = Question {
        act: Act::List,
        call: "getdents64",
        ..tmp_stat()
    };
    assert!(matches!(
        case.replay(stat_lease_fixture(&case, vec![list])),
        Err(Refusal::Unanswered { call: "getdents64", path, .. }) if path == Path::new("/tmp")
    ));
}

#[test]
fn ordinary_stat_without_a_verified_lease_stays_ordinary() {
    let case = Case::new();
    let walked = case.replay(case.log(vec![tmp_stat()], vec![])).unwrap();
    let id = asked(walked.shape(), Root::Host, b"tmp", Ask::STAT);
    assert!(!walked.shape().ask(id).contains(Ask::LEASE_ANCESTOR_STAT));
}

fn rejects_allocator_namespace_operation(case: &Case, child: impl FnOnce(PathBuf) -> Question) {
    let uid = rustix::process::geteuid().as_raw();
    let allocator = PathBuf::from(format!("/tmp/.fastgate-{uid}"));
    let queue_allocator_exists = allocator.is_dir();
    let lease = allocator.join("tt-walk-fixture");
    let name = case.fixture.path().file_name().unwrap();
    let sibling = allocator.join(name);
    assert!(!sibling.exists());
    let stat = Question {
        path: allocator.clone(),
        ..tmp_stat()
    };
    let log = case
        .log(vec![stat, child(sibling)], vec![])
        .with_scratch_evidence(lease.join("data"), Default::default(), Default::default());
    let result = case.replay(log);
    if queue_allocator_exists {
        assert!(result.is_err());
    } else {
        // The disk-only runner has no allocator. It cannot credit the claimed successful stat.
        assert!(matches!(
            result,
            Err(Refusal::Unanswered { call: "statx", path, .. }) if path == allocator
        ));
    }
}

#[test]
fn a_direct_creation_preserves_the_lease_allocators_namespace_question() {
    rejects_allocator_namespace_operation(&Case::new(), |path| change(2, "mkdir", path));
}

#[test]
fn a_direct_child_miss_preserves_the_lease_allocators_namespace_question() {
    rejects_allocator_namespace_operation(&Case::new(), |path| Question {
        order: 2,
        path,
        outcome: Outcome::Error("ENOENT".into()),
        ..tmp_stat()
    });
}

#[test]
fn an_existing_host_sibling_retains_ordinary_stat() {
    let case = Case::new();
    let sibling = Question {
        path: "/dev".into(),
        ..tmp_stat()
    };
    let walked = case
        .replay(stat_lease_fixture(&case, vec![sibling]))
        .unwrap();
    let id = asked(walked.shape(), Root::Host, b"dev", Ask::STAT);
    assert!(!walked.shape().ask(id).contains(Ask::LEASE_ANCESTOR_STAT));
}

mod stable;
