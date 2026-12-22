use super::{Duration, Files, Instant, Repo, checkout, from, reach};

#[test]
fn diagnostic_proof_depends_on_the_caller_even_with_a_warm_parse() {
    let dir = checkout(&[
        (
            "message.sh",
            "echo 'git diff --name-only --exit-code comparison' >&2",
        ),
        ("parent.sh", "sh message.sh 2>&1 | sh"),
        ("source.sh", "echo() { sh -c \"$1\"; }; . ./message.sh"),
        (
            "define.sh",
            "eval 'echo() { sh -c \"$1\"; }'; source message.sh",
        ),
        (
            "alias.sh",
            "shopt -s expand_aliases; alias echo='sh -c'; source message.sh",
        ),
        (
            "generate.sh",
            "printf 'git diff --name-only --exit-code comparison' > out.sh",
        ),
        ("generator.sh", "sh generate.sh; sh out.sh"),
    ]);
    let repo = Repo::open(dir.path()).unwrap();
    let files = Files::look(
        &repo,
        &dir.path().join(".git/idx"),
        &Default::default(),
        Instant::now() + Duration::from_secs(30),
    )
    .unwrap();
    let sources = Default::default();
    let env = Default::default();
    let run = |scripts: &[&str]| {
        reach(
            &sources,
            &files,
            Default::default(),
            scripts
                .iter()
                .map(|file| (dir.path().into(), vec!["sh".into(), file.to_string()], &env)),
            |_| {},
            None,
        )
    };
    assert!(run(&["message.sh"]).is_ok());
    for caller in [
        "parent.sh",
        "source.sh",
        "define.sh",
        "alias.sh",
        "generator.sh",
    ] {
        for order in [["message.sh", caller], [caller, "message.sh"]] {
            let why = run(&order).unwrap_err().0;
            assert!(why.contains("git diff"), "{order:?}: {why}");
        }
    }
    assert!(run(&["message.sh"]).is_ok());
}

#[test]
fn forwarded_tasks_reach_the_actual_consumer() {
    let dir = checkout(&[(
        "package.json",
        r#"{"scripts":{"dispatch":"npm run","indirect":"$RUN","wrapper":"sh send.sh","verify":"git diff --name-only --exit-code comparison","show":"echo","harmless":"true"}}"#,
    )]);
    std::fs::write(dir.path().join("send.sh"), "npm run \"$@\"").unwrap();
    let run = |script, name| from(dir.path(), "", &["npm", "run", script, "--", name]);
    assert!(run("show", "verify").is_ok());
    assert!(run("dispatch", "harmless").is_ok());
    for name in ["dispatch", "indirect", "wrapper"] {
        assert!(
            run(name, "verify").unwrap_err().contains("git diff"),
            "{name}"
        );
    }
    for names in [["harmless", "verify"], ["verify", "harmless"]] {
        let args = format!(
            "npm run dispatch -- {}; npm run dispatch -- {}",
            names[0], names[1]
        );
        assert!(
            from(dir.path(), "", &["sh", "-c", &args])
                .unwrap_err()
                .contains("git diff")
        );
    }
}

#[test]
fn caught_and_escaping_messages_are_not_diagnostics() {
    let dir = checkout(&[
        ("message.js", "throw new Error('docker info')"),
        (
            "caught.js",
            "try { throw new Error('docker info') } catch (e) { execSync(e.message) }",
        ),
        (
            "escaping.js",
            "function f(){throw new Error('docker info')} try {f()} catch(e){execSync(e.message)}",
        ),
        (
            "parent.js",
            "try {require('./message.js')} catch(e) {execSync(e.message)}",
        ),
        ("cli.sh", "node message.js 2>&1 | sh"),
    ]);
    assert!(from(dir.path(), "", &["node", "message.js"]).is_ok());
    for script in ["caught.js", "escaping.js", "parent.js", "cli.sh"] {
        let why = from(
            dir.path(),
            "",
            &[
                if script.ends_with(".sh") {
                    "sh"
                } else {
                    "node"
                },
                script,
            ],
        )
        .unwrap_err();
        assert!(why.contains("docker"), "{script}: {why}");
    }
}

#[test]
fn startup_files_and_inherited_functions_do_not_prove_a_builtin() {
    let dir = checkout(&[("warn.sh", "echo 'docker ps' >&2")]);
    let repo = Repo::open(dir.path()).unwrap();
    let files = Files::look(
        &repo,
        &dir.path().join(".git/idx"),
        &Default::default(),
        Instant::now() + Duration::from_secs(30),
    )
    .unwrap();
    let sources = Default::default();
    for binding in ["BASH_ENV", "ENV", "BASH_FUNC_echo%%"] {
        let env = [(binding.into(), "startup".into())].into();
        let args = vec!["bash".into(), "warn.sh".into()];
        let why = reach(
            &sources,
            &files,
            Default::default(),
            [(dir.path().into(), args, &env)],
            |_| {},
            None,
        )
        .unwrap_err();
        assert!(why.0.contains("docker"), "{binding}");
    }
}

#[test]
fn a_shell_counter_is_not_a_computed_command() {
    let dir = checkout(&[
        ("counter.sh", "i=1; while [ $i -le 2 ]; do i=$((i+1)); done"),
        ("nested.sh", "i=$((1+$(git rev-list --count HEAD)))"),
        ("program.sh", "$((i+1))"),
    ]);
    let run = |file| from(dir.path(), "", &["sh", file]).unwrap();
    assert!(run("counter.sh").computed.is_empty());
    assert!(!run("nested.sh").computed.is_empty());
    assert!(!run("program.sh").computed.is_empty());
}

#[test]
fn exception_handlers_can_run_an_uncaught_message() {
    let dir = checkout(&[
        (
            "ordinary.js",
            "process.on('exit',done); throw new Error('docker info')",
        ),
        (
            "handler.js",
            "process.on('uncaughtException',e=>execSync(e.message)); throw new Error('docker info')",
        ),
        (
            "monitor.js",
            "process.once('uncaughtExceptionMonitor',e=>execSync(e.message)); throw new Error('docker info')",
        ),
        (
            "name.js",
            "const event='uncaughtException'; process.prependListener(event,e=>execSync(e.message)); throw new Error('docker info')",
        ),
        (
            "capture.js",
            "process.setUncaughtExceptionCaptureCallback(e=>execSync(e.message)); throw new Error('docker info')",
        ),
    ]);
    assert!(from(dir.path(), "", &["node", "ordinary.js"]).is_ok());
    for script in ["handler.js", "monitor.js", "name.js", "capture.js"] {
        let why = from(dir.path(), "", &["node", script]).unwrap_err();
        assert!(why.contains("docker"), "{script}: {why}");
    }
}
