use super::*;

fn toolchain() -> Setup {
    let mut setup = Setup::new();
    setup.program = setup.home.parent().unwrap().join("cargo");
    for name in ["cargo", "cargo-clippy", "clippy-driver", "rustc"] {
        fs::write(setup.program.with_file_name(name), b"\x7fELF").unwrap();
    }
    setup
}

#[test]
fn only_pinned_images_and_current_descendants_prove_cargo_calls() {
    let setup = toolchain();
    let dispatch = setup.program.with_file_name("cargo-clippy");
    let driver = setup.program.with_file_name("clippy-driver");
    let rustc = setup.program.with_file_name("rustc");
    let events = format!(
        "1 stat(\"cargo\", {{st_mode=S_IFREG|0644}}) = 0\n\
         1 vfork() = 2\n\
         2 execve(\"{}\", [\"cargo-clippy\"], 0x0) = 0\n\
         2 stat(\"dispatch\", {{st_mode=S_IFREG|0644}}) = 0\n\
         2 vfork() = 3\n\
         3 execve(\"{}\", [\"clippy-driver\"], 0x0) = 0\n\
         3 stat(\"driver\", {{st_mode=S_IFREG|0644}}) = 0\n\
         3 vfork() = 4\n\
         4 execve(\"{}\", [\"rustc\"], 0x0) = 0\n\
         4 vfork() = 5\n\
         5 openat(AT_FDCWD</p>, \"made\", O_WRONLY|O_CREAT|O_EXCL, 0644) = 3</p/made>\n\
         5 execve(\"/elsewhere/rustc\", [\"rustc\"], 0x0) = 0\n\
         5 stat(\"same-basename\", {{st_mode=S_IFREG|0644}}) = 0\n\
         5 execve(\"{}\", [\"rustc\"], 0x0) = 0\n\
         5 stat(\"back\", {{st_mode=S_IFREG|0644}}) = 0\n\
         5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n\
         3 +++ exited with 0 +++\n2 +++ exited with 0 +++\n",
        dispatch.display(),
        driver.display(),
        rustc.display(),
        rustc.display(),
    );
    let log = setup.finish(&events, Some(setup.capture())).unwrap();
    for (name, expected) in [
        ("cargo", true),
        ("dispatch", true),
        ("driver", true),
        ("made", true),
        ("same-basename", false),
        ("back", false),
    ] {
        let call = log
            .questions()
            .iter()
            .chain(log.outputs())
            .find(|call| call.path == Path::new(name))
            .unwrap();
        assert_eq!(
            log.verified_cargo_call(call.order, call.pid),
            expected,
            "{name}"
        );
        assert!(!log.verified_cargo_call(call.order, call.pid + 10));
    }
    let without_proof = QuestionLog::from_parts(
        log.root().to_owned(),
        log.cwd().to_owned(),
        log.questions().to_vec(),
        log.outputs().to_vec(),
        0,
    );
    assert!(
        without_proof
            .questions()
            .iter()
            .chain(without_proof.outputs())
            .all(|call| !without_proof.verified_cargo_call(call.order, call.pid))
    );
}

#[test]
fn a_replaced_pinned_compiler_does_not_prove_its_calls() {
    let setup = toolchain();
    let proof = setup.capture();
    let rustc = setup.program.with_file_name("rustc");
    fs::rename(&rustc, rustc.with_file_name("old-rustc")).unwrap();
    fs::write(&rustc, b"\x7fELF").unwrap();
    let events = format!(
        "1 execve(\"{}\", [\"rustc\"], 0x0) = 0\n\
         1 stat(\"input\", {{st_mode=S_IFREG|0644}}) = 0\n",
        rustc.display(),
    );
    assert_bookkeeping_refusal(
        setup.finish(&events, Some(proof)),
        &[&format!(
            "pinned executable {} changed identity",
            rustc.display()
        )],
    );
}

#[test]
fn the_streaming_cargo_bootstrap_cannot_project_without_its_launch_sample() {
    let setup = toolchain();
    let helper = std::env::current_exe().unwrap();
    let stream = format!(
        "1 execve(\"{helper}\", [...], 0x0) = 0\n\
         1 execve(\"{helper}\", [...], 0x0) = 0\n\
         1 vfork() = 2\n\
         2 execve(\"{cargo}\", [...], 0x0) = 0\n\
         2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n",
        helper = helper.display(),
        cargo = setup.program.display(),
    );
    let result = decode_narrow(
        Cursor::new(stream),
        Path::new("/p"),
        "/p".into(),
        vec![],
        None,
        Some(setup.capture().with_streaming_producer()),
    )
    .into_questions(Some(0));
    assert_bookkeeping_refusal(
        result,
        &["the measured streaming Cargo producer exec could not be verified"],
    );
}

#[test]
fn a_different_pid_cannot_reuse_the_streaming_cargo_helper_role() {
    let setup = toolchain();
    let helper = std::env::current_exe().unwrap();
    let stream = format!(
        "1 execve(\"{helper}\", [...], 0x0) = 0\n\
         1 vfork() = 2\n\
         2 execve(\"{helper}\", [...], 0x0) = 0\n\
         2 vfork() = 3\n\
         3 execve(\"{cargo}\", [...], 0x0) = 0\n\
         3 stat(\"input\", {{st_mode=S_IFREG|0644}}) = 0\n\
         3 +++ exited with 0 +++\n2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n",
        helper = helper.display(),
        cargo = setup.program.display(),
    );
    let log = decode_narrow(
        Cursor::new(stream),
        Path::new("/p"),
        "/p".into(),
        vec![],
        None,
        Some(setup.capture().with_streaming_producer()),
    )
    .into_questions(Some(0))
    .unwrap();
    let input = log
        .questions()
        .iter()
        .find(|call| call.path == Path::new("input"))
        .unwrap();
    assert!(!log.verified_cargo_call(input.order, input.pid));
}
