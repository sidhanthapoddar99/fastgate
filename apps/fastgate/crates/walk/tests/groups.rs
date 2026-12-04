use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Digest, Label, Root, Shape};
use fastgate_walk::{Certified, Roots, walk_native, walk_native_with_groups};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

#[test]
fn attributed_calls_keep_their_own_asks_from_the_last_log_across_pid_reuse() {
    let fixture = super::walk::fixture();
    let root = fixture.path();
    prepare_files(root);
    let logs = [preflight(root), check(root)];
    let roots = Roots::new(root).unwrap();
    let first = Digest::of(b"link");
    let second = Digest::of(b"listing");
    let groups = BTreeMap::from([
        ((1, 7), vec![first]),
        ((3, 7), vec![second]),
        ((5, 7), vec![first]),
    ]);
    let ordinary = walk_native(&logs, &roots, Certified::default(), None, 1).unwrap();
    let attributed =
        walk_native_with_groups(&logs, &roots, Certified::default(), None, 1, &groups).unwrap();
    assert_eq!(ordinary.shape(), attributed.shape());
    assert!(ordinary.group_shapes().is_none());

    let shapes = attributed
        .group_shapes()
        .expect("complete group attribution");
    assert_eq!(shapes.len(), 2);
    let linked = &shapes[&first];
    let listed = &shapes[&second];
    for (path, asks) in [
        (&b"alias.rs"[..], Ask::LINK),
        (&b"src/input.rs"[..], Ask::READ),
        (&b"src"[..], Ask::ENTER),
        (&b"mapped-out"[..], Ask::ENTER),
    ] {
        super::walk::asked(linked, Root::Checkout, path, asks);
    }
    super::walk::asked(listed, Root::Checkout, b"src", Ask::LIST);
    assert!(!linked.ask(find(linked, "src").unwrap()).contains(Ask::LIST));
    assert!(
        !linked
            .ask(find(linked, "src/input.rs").unwrap())
            .contains(Ask::STAT)
    );
    for path in ["preflight", "other-pid", "plain-out"] {
        assert!(
            find(linked, path).is_none(),
            "unexpected {path} in {linked:?}"
        );
        assert!(
            find(listed, path).is_none(),
            "unexpected {path} in {listed:?}"
        );
    }
    for group in shapes.values() {
        for id in group.labels() {
            let whole = attributed.shape().find(&group.label(id)).unwrap();
            assert!(attributed.shape().ask(whole).contains(group.ask(id)));
        }
    }
}

fn preflight(root: &Path) -> QuestionLog {
    log(
        root,
        vec![opened(root, 1, "preflight", "preflight")],
        vec![],
    )
}

fn check(root: &Path) -> QuestionLog {
    let listing = Question {
        call: "getdents64",
        act: Act::List,
        flags: String::new(),
        ..question(root, 3, "src")
    };
    let stat = Question {
        call: "statx",
        act: Act::Stat,
        flags: String::new(),
        ..question(root, 2, "src/input.rs")
    };
    let another_pid = Question {
        pid: 8,
        ..opened(root, 3, "other-pid", "other-pid")
    };
    log(
        root,
        vec![
            opened(root, 1, "alias.rs", "src/input.rs"),
            stat,
            listing,
            another_pid,
        ],
        [("mapped-out/result", 5), ("plain-out/result", 6)]
            .into_iter()
            .map(|(path, order)| output(root, order, path))
            .collect(),
    )
}

#[test]
fn exceeding_the_attribution_allowance_keeps_no_partial_groups() {
    let fixture = super::walk::fixture();
    let root = fixture.path();
    prepare_files(root);
    let groups = BTreeMap::from([
        ((1, 7), vec![Digest::of(b"first")]),
        (
            (3, 7),
            (0_u32..4097)
                .map(|index| Digest::of(&index.to_le_bytes()))
                .collect(),
        ),
    ]);
    let walked = walk_native_with_groups(
        &[check(root)],
        &Roots::new(root).unwrap(),
        Certified::default(),
        None,
        1,
        &groups,
    )
    .unwrap();
    assert!(walked.group_shapes().is_none());
    assert!(find(walked.shape(), "src/input.rs").is_some());
    assert!(find(walked.shape(), "other-pid").is_some());
}

fn prepare_files(root: &Path) {
    for folder in ["src", "plain-out", "mapped-out"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    for path in [
        "src/input.rs",
        "preflight",
        "other-pid",
        "plain-out/result",
        "mapped-out/result",
    ] {
        fs::write(root.join(path), b"fixture").unwrap();
    }
    symlink("src/input.rs", root.join("alias.rs")).unwrap();
}

#[test]
fn a_group_includes_the_executables_implicitly_loaded_by_the_kernel() {
    let fixture = super::walk::fixture();
    let root = fixture.path();
    let script = root.join("script");
    fs::write(&script, b"#!/bin/dash\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let exec = Question {
        act: Act::Exec,
        call: "execve",
        flags: String::new(),
        ..question(root, 1, "script")
    };
    let interpreter = Path::new("/bin/dash").canonicalize().unwrap();
    let loader = fastgate_observe::executable_interpreter(&interpreter)
        .unwrap()
        .unwrap()
        .canonicalize()
        .unwrap();
    let group = Digest::of(b"executable");
    let walked = walk_native_with_groups(
        &[log(root, vec![exec], vec![])],
        &Roots::new(root).unwrap(),
        Certified::default(),
        None,
        1,
        &BTreeMap::from([((1, 7), vec![group])]),
    )
    .unwrap();
    let grouped = &walked.group_shapes().unwrap()[&group];
    let executables = [script, interpreter, loader];
    for executable in executables {
        assert!(
            grouped.labels().any(|id| {
                grouped.ask(id).contains(Ask::EXEC)
                    && walked.path(&grouped.label(id)).as_ref() == Some(&executable)
            }),
            "missing {}",
            executable.display()
        );
    }
}

fn log(root: &Path, questions: Vec<Question>, outputs: Vec<Question>) -> QuestionLog {
    QuestionLog::from_parts(root.to_owned(), root.to_owned(), questions, outputs, 0)
}

fn find(shape: &Shape, path: &str) -> Option<fastgate_tree::LabelId> {
    shape.find(&Label::new(Root::Checkout, path.as_bytes()).unwrap())
}

fn question(root: &Path, order: u64, path: &str) -> Question {
    Question {
        order,
        pid: 7,
        call: "openat",
        act: Act::Open,
        base: Base::Cwd(root.to_owned()),
        path: PathBuf::from(path),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}

fn opened(root: &Path, order: u64, path: &str, target: &str) -> Question {
    Question {
        kernel: Some(Kernel::Path(root.join(target))),
        ..question(root, order, path)
    }
}

fn output(root: &Path, order: u64, path: &str) -> Question {
    Question {
        flags: "O_WRONLY|O_CREAT|O_EXCL".into(),
        ..opened(root, order, path, path)
    }
}
