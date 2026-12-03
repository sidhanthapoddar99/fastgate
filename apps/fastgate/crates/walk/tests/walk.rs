use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Label, LabelId, Lane, Root, Shape};
use fastgate_walk::{Certified, NO_KERNEL_NAME, Refusal, Roots, Seen, Walked, walk};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

pub(super) fn fixture() -> TempDir {
    let runtime = PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime"));
    fs::create_dir_all(&runtime).expect("create the checkout's fixture runtime");
    tempfile::Builder::new()
        .prefix("walk-")
        .tempdir_in(runtime)
        .expect("create a walk fixture")
}

fn question(checkout: &Path, path: &str, outcome: Outcome) -> Question {
    Question {
        order: 0,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Cwd(checkout.to_owned()),
        path: path.into(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome,
        kernel: None,
    }
}

fn opened(checkout: &Path, path: &str, kernel: &Path) -> Question {
    Question {
        kernel: Some(Kernel::Path(kernel.to_owned())),
        ..question(checkout, path, Outcome::Ok)
    }
}

fn replay(checkout: &Path, question: Question, certified: Certified) -> Result<Walked, Refusal> {
    let log = QuestionLog::from_parts(
        checkout.to_owned(),
        checkout.to_owned(),
        vec![question],
        vec![],
        0,
    );
    walk(&[log], &Roots::new(checkout).unwrap(), certified)
}

const CERTIFIED: Certified = Certified {
    portable: true,
    stable_paths: true,
};

pub(super) fn asked(shape: &Shape, root: Root, path: &[u8], ask: Ask) -> LabelId {
    let label = Label::new(root, path).unwrap();
    let id = shape
        .find(&label)
        .unwrap_or_else(|| panic!("missing {label}"));
    assert!(shape.ask(id).contains(ask), "{label} lacks {ask:?}");
    id
}

#[test]
fn a_logged_enoent_is_refused_when_the_directory_and_file_now_exist() {
    let fixture = fixture();
    let checkout = fixture.path();
    let logged = question(checkout, "during-run/file", Outcome::Error("ENOENT".into()));
    let before = replay(checkout, logged.clone(), CERTIFIED).unwrap();
    let missing = asked(before.shape(), Root::Checkout, b"during-run", Ask::EXISTS);
    assert_eq!(
        before.seen(&before.shape().label(missing)),
        Some(&Seen::Absent)
    );

    fs::create_dir(checkout.join("during-run")).unwrap();
    fs::write(checkout.join("during-run/file"), b"arrived later").unwrap();

    let failure = replay(checkout, logged, CERTIFIED).unwrap_err();
    assert!(matches!(failure, Refusal::Mismatch { logged, .. } if logged == "ENOENT"));
}

#[test]
fn a_logged_enotdir_keeps_the_non_directory_that_stopped_the_lookup() {
    let fixture = fixture();
    let checkout = fixture.path();
    fs::write(checkout.join("plain"), b"a file").unwrap();
    let logged = question(checkout, "plain/child", Outcome::Error("ENOTDIR".into()));
    let walked = replay(checkout, logged, CERTIFIED).unwrap();
    let blocker = asked(walked.shape(), Root::Checkout, b"plain", Ask::EXISTS);
    let Some(Seen::Present(present)) = walked.seen(&walked.shape().label(blocker)) else {
        panic!("the non-directory is part of the answer");
    };
    assert_eq!(present.stamp().kind(), fastgate_answer::Kind::File);
}

#[test]
fn a_relative_tool_link_records_each_hop_and_reads_the_target() {
    let fixture = fixture();
    let checkout = fixture.path();
    fs::create_dir_all(checkout.join("node_modules/.bin")).unwrap();
    fs::create_dir(checkout.join("node_modules/pkg")).unwrap();
    let target = checkout.join("node_modules/pkg/tool.js");
    fs::write(&target, b"tool").unwrap();
    symlink("../pkg/entry", checkout.join("node_modules/.bin/tool")).unwrap();
    symlink("tool.js", checkout.join("node_modules/pkg/entry")).unwrap();
    let logged = opened(checkout, "node_modules/.bin/tool", &target);

    let walked = replay(checkout, logged, CERTIFIED).unwrap();
    let shape = walked.shape();
    let first = asked(shape, Root::Checkout, b"node_modules/.bin/tool", Ask::LINK);
    let second = asked(shape, Root::Checkout, b"node_modules/pkg/entry", Ask::LINK);
    for (link, raw) in [(first, &b"../pkg/entry"[..]), (second, &b"tool.js"[..])] {
        let Some(Seen::Present(present)) = walked.seen(&shape.label(link)) else {
            panic!("a traversed link must have an observation");
        };
        assert_eq!(present.link(), Some(raw));
    }
    asked(
        shape,
        Root::Checkout,
        b"node_modules/pkg/tool.js",
        Ask::READ,
    );
    assert_eq!(
        shape
            .labels()
            .filter(|id| shape.ask(*id).contains(Ask::LINK))
            .count(),
        2
    );
}

#[test]
fn upward_module_search_uses_steps_instead_of_the_slot_name() {
    let fixture = fixture();
    let parent = fixture.path();
    let checkout = parent.join(".worktrees/slot-47");
    let target = parent.join("node_modules/pkg/index.js");
    fs::create_dir_all(&checkout).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"module").unwrap();
    let logged = opened(&checkout, "../../node_modules/pkg/index.js", &target);

    let walked = replay(&checkout, logged, CERTIFIED).unwrap();
    let up = Root::up(2).unwrap();
    let id = asked(walked.shape(), up, b"node_modules/pkg/index.js", Ask::READ);
    assert_eq!(
        walked.shape().label(id).to_string(),
        "up:2/node_modules/pkg/index.js"
    );
    assert_eq!(walked.path(&walked.shape().label(id)), Some(target));
}

#[test]
fn executing_a_shebang_script_adds_the_interpreter_and_its_elf_loader() {
    let fixture = fixture();
    let checkout = fixture.path();
    let interpreter = Path::new("/bin/dash").canonicalize().unwrap();
    let script = checkout.join("script");
    fs::write(&script, b"#!/bin/dash\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let logged = Question {
        act: Act::Exec,
        call: "execve",
        flags: String::new(),
        ..question(checkout, "script", Outcome::Ok)
    };

    let walked = replay(checkout, logged, CERTIFIED).unwrap();
    asked(walked.shape(), Root::Checkout, b"script", Ask::EXEC);
    let loader = fastgate_observe::executable_interpreter(&interpreter)
        .unwrap()
        .expect("the host dash is dynamically linked")
        .canonicalize()
        .unwrap();
    for executable in [interpreter, loader] {
        assert!(
            walked.shape().labels().any(|id| {
                walked.shape().ask(id).contains(Ask::EXEC)
                    && walked.path(&walked.shape().label(id)).as_ref() == Some(&executable)
            }),
            "{} lacks EXEC",
            executable.display()
        );
    }
}

#[test]
fn a_different_kernel_name_refuses_even_a_certified_adapter() {
    let fixture = fixture();
    let checkout = fixture.path();
    fs::write(checkout.join("requested"), b"a").unwrap();
    fs::write(checkout.join("opened"), b"b").unwrap();
    let logged = opened(checkout, "requested", &checkout.join("opened"));

    let failure = replay(checkout, logged, CERTIFIED).unwrap_err();
    assert!(
        matches!(failure, Refusal::KernelName { path, .. } if path == checkout.join("requested"))
    );
}

#[test]
fn rebasing_the_log_to_another_checkout_keeps_the_portable_labels() {
    let fixture = fixture();
    let [left, right] = ["first-checkout", "second-checkout"].map(|name| {
        let checkout = fixture.path().join(name);
        fs::create_dir_all(checkout.join("src")).unwrap();
        let target = checkout.join("src/read");
        fs::write(&target, b"same input").unwrap();
        replay(&checkout, opened(&checkout, "src/read", &target), CERTIFIED).unwrap()
    });
    let labels = |run: &Walked| {
        let shape = run.shape();
        shape.labels().map(|id| shape.label(id)).collect::<Vec<_>>()
    };
    assert_eq!(labels(&left), labels(&right));
    assert_eq!(left.shape().digest(), right.shape().digest());
    asked(left.shape(), Root::Checkout, b"src/read", Ask::READ);
}

#[test]
fn a_forbidden_name_reached_through_a_symlink_gives_no_record() {
    let fixture = fixture();
    let checkout = fixture.path();
    symlink(".env", checkout.join("ordinary-name")).unwrap();
    let logged = question(checkout, "ordinary-name", Outcome::Error("ENOENT".into()));

    let failure = replay(checkout, logged, CERTIFIED).unwrap_err();
    assert!(matches!(failure, Refusal::Forbidden { path } if path == checkout.join(".env")));
}

#[test]
fn a_stat_without_a_certified_path_names_the_operational_reason() {
    let fixture = fixture();
    let checkout = fixture.path();
    fs::write(checkout.join("input"), b"input").unwrap();
    let stat = Question {
        act: Act::Stat,
        call: "newfstatat",
        flags: String::new(),
        ..question(checkout, "input", Outcome::Ok)
    };

    let walked = replay(checkout, stat, Certified::default()).unwrap();
    let Lane::Operational(reasons) = walked.lane() else {
        panic!("the recorder has no kernel name for this stat");
    };
    assert!(reasons.iter().any(|reason| reason == NO_KERNEL_NAME));
}
