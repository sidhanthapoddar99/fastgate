use super::{checkout, from};

#[test]
fn forwarded_options_still_select_tests_and_reach_services() {
    let dir = checkout(&[(
        "package.json",
        r#"{"scripts":{"verify":"vitest run","second":"ssh prod"}}"#,
    )]);
    let run = |arg| from(dir.path(), "", &["npm", "run", "verify", "--", arg]);
    assert!(run("--changed=comparison").unwrap().git_selection);
    for arg in ["--last-failed", "docker"] {
        let why = run(arg).unwrap_err();
        assert!(why.contains(arg), "{why}");
    }
    assert!(run("second").is_ok());
}

#[test]
fn shell_positionals_can_select_from_history() {
    let dir = checkout(&[]);
    let seen = from(
        dir.path(),
        "",
        &[
            "sh",
            "-c",
            r#"exec "$@""#,
            "dummy",
            "git",
            "diff",
            "--name-only",
            "comparison",
        ],
    )
    .unwrap();
    assert!(seen.git_selection);
}

#[test]
fn shell_input_can_observe_the_index() {
    let dir = checkout(&[("check.sh", "sh <<'END'\ngit diff --cached --quiet\nEND\n")]);
    assert!(from(dir.path(), "", &["sh", "check.sh"]).unwrap().git);
}

#[test]
fn inline_shells_do_not_spend_the_script_budget() {
    let dir = checkout(&[
        ("one", "sh two"),
        ("two", "sh three"),
        ("three", "sh four"),
        ("four", "docker inspect image"),
    ]);
    let why = from(dir.path(), "", &["sh", "-c", "sh one"]).unwrap_err();
    assert!(why.contains("docker"), "{why}");
}

#[test]
fn generated_commands_are_not_diagnostics() {
    let dir = checkout(&[
        ("generator.js", "console.log('docker info')"),
        ("printf", "exec \"$@\""),
    ]);
    for body in [
        "printf 'docker info' | sh",
        "node generator.js | sh",
        "./printf docker info",
        "printf 'docker info' > run.sh; sh run.sh",
    ] {
        let why = from(dir.path(), "", &["sh", "-c", body]).unwrap_err();
        assert!(why.contains("docker"), "{body}: {why}");
    }
}

#[test]
fn a_service_allowlist_can_guard_a_computed_program() {
    let dir = checkout(&[(
        "run.ts",
        r#"
        const program = JSON.parse(input).engine;
        if (['docker','podman'].includes(program)) Bun.spawn([program,'run','image']);
        throw new Error("ssh unavailable");
    "#,
    )]);
    let why = from(dir.path(), "", &["bun", "run.ts"]).unwrap_err();
    assert!(
        why.contains("docker") && why.contains("podman") && !why.contains("ssh"),
        "{why}"
    );
}

#[test]
fn only_literal_builtin_diagnostics_are_data() {
    for body in [
        "echo 'docker info' >&2",
        "printf '%s' 'docker info' >&2",
        "if true; then echo 'docker info' >&2; exit 1; fi",
    ] {
        let dir = checkout(&[("diagnostic.sh", body)]);
        for argv in [&["sh", "diagnostic.sh"][..], &["sh", "-c", body]] {
            let seen = from(dir.path(), "", argv).unwrap();
            assert!(seen.words.contains("docker"), "{body}");
        }
    }
    for body in [
        "echo() { command \"$@\"; }; echo docker >&2",
        "alias printf=exec; printf docker >&2",
        "printf -v script 'docker info'; eval \"$script\"",
        "out=$(echo 'docker info'); sh -c \"$out\"",
        "echo 'docker info' >&2; docker ps",
        "echo 'docker info' 2>&1 | sh",
        "exec 2>script; echo 'docker info' >&2; sh script",
        "echo 'docker info' > diagnostic.txt",
        "echo 'docker info' > script; sh script",
        "echo $(docker info) >&2",
        "./echo docker >&2",
        "echo 'docker info' >&2; if",
    ] {
        let dir = checkout(&[("main.sh", body)]);
        let why = from(dir.path(), "", &["sh", "main.sh"]).unwrap_err();
        assert!(why.contains("docker"), "{body}: {why}");
    }
}

#[test]
fn every_refusal_route_requires_an_inert_occurrence_to_suppress_it() {
    use super::super::{Sources, walk};
    let dir = checkout(&[
        (
            "helper",
            "ssh host; docker info; pytest --lf; git fetch origin",
        ),
        (
            "call.ts",
            "Bun.spawn(['helper']); throw new Error('helper');",
        ),
        ("data.ts", "throw new Error('helper')"),
        ("opaque.py", "run('helper')"),
        ("filter.ts", "if (['helper'].includes(name)) spawn(name)"),
        ("check.sh", "sh <<'END'\nhelper\nEND\n"),
        ("Makefile", "test:\n\thelper\n"),
        (
            "package.json",
            r#"{"scripts":{"test":"helper","dispatch":"npm run","verify":"helper"}}"#,
        ),
    ]);
    let repo = super::Repo::open(dir.path()).unwrap();
    let files = super::Files::look(
        &repo,
        &dir.path().join(".git/idx"),
        &Default::default(),
        super::Instant::now() + super::Duration::from_secs(30),
    )
    .unwrap();
    let sources = Sources::default();
    let env = Default::default();
    let run = |args: &[&str]| {
        walk(
            &sources,
            &files,
            Default::default(),
            true,
            [(
                dir.path().into(),
                args.iter().map(|s| s.to_string()).collect(),
                &env,
            )],
        )
    };
    let vetoes = ["ssh", "docker", "--lf", "git fetch"];
    for args in [
        &["helper"][..],
        &["sh", "-c", "helper"],
        &["sh", "check.sh"],
        &["bun", "call.ts"],
        &["bun", "filter.ts"],
        &["make", "test"],
        &["npm", "test"],
        &["npm", "run", "dispatch", "--", "verify"],
        &["python", "opaque.py"],
        &["npm", "run", "other", "--", "helper"],
        &["sh", "-c", "exec \"$@\"", "zero", "helper"],
    ] {
        let reader = run(args);
        let reasons = reader.explain().0;
        for reason in vetoes {
            assert!(reasons.contains(reason), "{args:?}: {reasons}");
        }
    }
    for args in [&["bun", "data.ts"][..], &["sh", "-c", "echo 'helper' >&2"]] {
        let reader = run(args);
        assert!(reader.reasons.is_empty());
        for reason in vetoes {
            assert!(
                reader
                    .reasons
                    .suppressed
                    .iter()
                    .any(|(why, proof)| why.contains(reason) && proof.words() == ["helper"]),
                "{args:?}: {reason}"
            );
        }
    }
}
