use super::{checkout, from, with_images};

#[test]
fn command_positions_distinguish_programs_from_messages() {
    let dir = checkout(&[
        ("entry", "#!/bin/bash\nsource \"$ROOT/lib.sh\"\n"),
        ("lib.sh", "docker info\n"),
        (
            "note.ts",
            r#"// Bun.spawn(["./entry"])
            const note: string = "An entry blocked the build";
            console.log("docker", "entry");"#,
        ),
        ("call.ts", r#"Bun.spawn(["bash", "entry", "check"]);"#),
        (
            "call.js",
            r#"import {spawn} from "node:child_process"; spawn("./entry", []);"#,
        ),
        ("note.sh", "echo 'entry'; printf '%s' docker # ./entry\n"),
        ("call.sh", "if true; then exec ./entry; fi\n"),
        (
            "package.json",
            r#"{"scripts":{"note":"echo entry","call":"./entry"}}"#,
        ),
    ]);
    for argv in [
        &["bun", "note.ts"][..],
        &["bash", "note.sh"],
        &["printf", "entry"],
        &["npm", "run", "note"],
        &["sh", "-c", "echo 'entry'"],
    ] {
        assert!(from(dir.path(), "", argv).is_ok(), "{argv:?}");
    }
    for argv in [
        &["bun", "call.ts"][..],
        &["node", "call.js"],
        &["bash", "call.sh"],
        &["npm", "run", "call"],
        &["sh", "-c", "echo ok && ./entry"],
    ] {
        let why = from(dir.path(), "", argv).unwrap_err();
        assert!(why.contains("`docker` in `lib.sh`"), "{argv:?}: {why}");
    }
}

#[test]
fn only_program_arguments_and_real_substitutions_launch_commands() {
    let dir = checkout(&[
        ("danger", "docker info"),
        (
            "package.json",
            r#"{"scripts":{"show":"echo hi","danger":"./danger"}}"#,
        ),
        (
            "test.ts",
            r#"import {execFile as run} from "node:child_process";
            run("./danger", ["name"]);"#,
        ),
        (
            "test.cjs",
            r#"const cp = require("child_process"); cp.exec("echo ok && ./danger")"#,
        ),
        (
            "launch.ts",
            r#"Bun.spawn({cmd:["bun",join(import.meta.dir,"test.ts")]})"#,
        ),
        (
            "text.ts",
            r#"const message = "exec('./danger')"; /danger/.exec(message);
            const task = {spawn(s: string){}}; task.spawn("danger");"#,
        ),
        ("script.sh", "source \"$(dirname \"$0\")/danger\""),
    ]);
    for argv in [
        &["npm", "run", "show", "--", "danger"][..],
        &["bun", "text.ts"],
        &["sh", "-c", "echo '$(./danger)'"],
        &["sh", "-c", "command -v danger"],
    ] {
        assert!(from(dir.path(), "", argv).is_ok(), "{argv:?}");
    }
    for argv in [
        &["bun", "launch.ts"][..],
        &["node", "test.cjs"],
        &["sh", "script.sh"],
        &["sh", "-c", "out=$(./danger)"],
    ] {
        let why = from(dir.path(), "", argv).unwrap_err();
        assert!(why.contains("`docker` in `danger`"), "{argv:?}: {why}");
    }
}

#[test]
fn node_shell_modes_dynamic_arguments_and_child_folders_are_inputs() {
    for code in [
        r#"spawnSync("git diff --cached --quiet", {shell:true})"#,
        r#"spawnSync("sh", ["-c", body])"#,
        r#"spawnSync("sh", argv)"#,
        r#"Bun.spawn(["bash",...argv])"#,
        r#"spawnSync("sh", ["guard.sh"], {cwd:"nested"})"#,
        "import {$} from 'bun'; $`sh ${script}`",
    ] {
        let dir = checkout(&[("main.ts", code), ("nested/guard.sh", "git tag --list")]);
        let r = from(dir.path(), "", &["bun", "main.ts"]).unwrap();
        assert!(r.git || !r.computed.is_empty(), "{code}: {r:?}");
    }
}

#[test]
fn shell_expansions_and_indirect_shell_commands_are_not_inert() {
    for code in [
        "for tag in $(git tag --list bad); do exit 1; done",
        "case $(git tag) in bad) exit 1;; esac",
        "[[ -z $(git tag) ]]",
        "echo test >\"$(git tag)\"",
        "cmd='git diff --cached --quiet'; sh -c \"$cmd\"",
    ] {
        let dir = checkout(&[("main.sh", code)]);
        let r = from(dir.path(), "", &["bash", "main.sh"]).unwrap();
        assert!(r.git || !r.computed.is_empty(), "{code}: {r:?}");
    }
    let dir = checkout(&[("main.sh", "echo '$(git tag)'")]);
    let r = from(dir.path(), "", &["bash", "main.sh"]).unwrap();
    assert!(!r.git && r.computed.is_empty());
}

#[test]
fn workspace_scripts_and_multi_task_commands_follow_their_actual_tasks() {
    let dir = checkout(&[
        (
            "ui/package.json",
            r#"{"name":"ui","scripts":{"verify":"git tag"}}"#,
        ),
        (
            "package.json",
            r#"{"scripts":{"lint":"true","verify":"git tag"}}"#,
        ),
    ]);
    for argv in [
        &["yarn", "workspace", "ui", "run", "verify"][..],
        &["npm-run-all", "lint", "verify"],
    ] {
        assert!(from(dir.path(), "", argv).unwrap().git, "{argv:?}");
    }
}

#[test]
fn launched_modules_and_nested_interpreters_keep_their_git_input() {
    let dir = checkout(&[
        ("guard.cjs", "require('child_process').execSync('git tag')"),
        ("side.mjs", "import './guard.cjs';"),
        ("app.cjs", "true"),
        ("guard.sh", "git tag"),
        (
            "app.py",
            "import subprocess\nsubprocess.run(['sh','guard.sh'])",
        ),
    ]);
    for argv in [
        &["node", "--require", "./guard.cjs", "app.cjs"][..],
        &["node", "side.mjs"],
        &["python3", "app.py"],
    ] {
        assert!(from(dir.path(), "", argv).unwrap().git, "{argv:?}");
    }
}

#[test]
fn a_computed_program_keeps_literal_selection_reasons() {
    for (code, why) in [
        (
            "const tool='git'; spawnSync(tool,['diff','--name-only','main'])",
            "git diff",
        ),
        ("Bun.spawn([program,'--lf'])", "--lf"),
        ("spawnSync(program,['--onlyChanged'])", "--onlyChanged"),
        ("const tool='docker'; spawnSync(tool,['ps'])", "docker"),
    ] {
        let dir = checkout(&[("main.ts", code)]);
        assert!(
            from(dir.path(), "", &["bun", "main.ts"])
                .unwrap_err()
                .contains(why),
            "{code}"
        );
    }
}

#[test]
fn engine_overrides_survive_wrappers_shells_and_sources() {
    let dir = checkout(&[
        ("invoke", "docker run image"),
        (
            "main.js",
            r#"spawnSync("docker",["run","image"],{env:{DOCKER_HOST:"ssh://other"}})"#,
        ),
    ]);
    for argv in [
        &[
            "env",
            "DOCKER_HOST=ssh://other",
            "sh",
            "-c",
            "docker run image",
        ][..],
        &["sh", "-c", "export DOCKER_HOST=ssh://other; . ./invoke"],
        &["node", "main.js"],
    ] {
        assert!(
            with_images(dir.path(), "", argv, true)
                .unwrap_err()
                .contains("DOCKER_HOST"),
            "{argv:?}"
        );
    }
    assert!(with_images(dir.path(), "", &["sh", "-c", "docker run image"], true).is_ok());
}

#[test]
fn a_task_in_a_shared_manifest_names_only_its_own_caller() {
    let dir = checkout(&[
        ("a.sh", "npm run safe"),
        ("b.sh", "npm run remote"),
        (
            "package.json",
            r#"{"scripts":{"safe":"true","remote":"docker ps"}}"#,
        ),
    ]);
    let why = from(dir.path(), "", &["sh", "-c", "sh a.sh; sh b.sh"]).unwrap_err();
    assert!(why.contains("b.sh") && !why.contains("a.sh"), "{why}");
}
