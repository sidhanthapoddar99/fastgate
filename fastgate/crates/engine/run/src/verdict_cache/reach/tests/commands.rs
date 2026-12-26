use super::{checkout, from, with_images};

#[test]
fn command_positions_distinguish_programs_from_messages() {
    let dir = checkout(&[
        ("entry", "#!/bin/bash\nsource \"$ROOT/lib.sh\"\n"),
        ("lib.sh", "docker info\n"),
        (
            "note.ts",
            r#"// Bun.spawn(["./entry"])
            if (busy) throw new Error("An entry blocked the build");
            throw new Error("docker");"#,
        ),
        ("call.ts", r#"Bun.spawn(["bash", "entry", "check"]);"#),
        (
            "call.js",
            r#"import {spawn} from "node:child_process"; spawn("./entry", []);"#,
        ),
        ("note.sh", "echo 'entry' >&2; printf '%s' docker >&2\n"),
        ("call.sh", "if true; then exec ./entry; fi\n"),
        (
            "package.json",
            r#"{"scripts":{"note":"echo entry >&2","call":"./entry"}}"#,
        ),
    ]);
    for argv in [
        &["bun", "note.ts"][..],
        &["bash", "note.sh"],
        &["sh", "-c", "echo 'entry' >&2"],
    ] {
        assert!(from(dir.path(), "", argv).is_ok(), "{argv:?}");
    }
    for argv in [
        &["bun", "call.ts"][..],
        &["node", "call.js"],
        &["bash", "call.sh"],
        &["npm", "run", "call"],
        &["npm", "run", "note"],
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
            r#"{"scripts":{"show":"echo hi","second":"./danger"}}"#,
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
            r#"// exec('./danger')
            throw new Error("danger");"#,
        ),
        ("script.sh", "source \"$(dirname \"$0\")/danger\""),
    ]);
    for argv in [
        &["npm", "run", "show", "--", "second"][..],
        &["bun", "text.ts"],
    ] {
        assert!(from(dir.path(), "", argv).is_ok(), "{argv:?}");
    }
    for argv in [
        &["bun", "launch.ts"][..],
        &["npm", "run", "show", "--", "danger"],
        &["sh", "-c", "echo '$(./danger)'"],
        &["sh", "-c", "command -v danger"],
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
    // The word still counts as input evidence, but this argument starts no program.
    assert!(r.git && r.computed.is_empty());
}

/// A command that makes the folder of a file hides nothing when the rest names it. One that makes a
/// part of its name does, and so does no command that only makes an argument.
#[test]
fn a_command_inside_the_name_of_a_script_hides_it() {
    for (code, hides) in [
        ("sh \"tools/$(cat word).sh\"", true),
        ("sh tools/`cat word`.sh", true),
        ("./tools/$(cat word) --all", true),
        (". \"$(dirname \"$0\")/lib-$(uname).sh\"", true),
        ("$(cat word).sh", true),
        (r#"sh "$(cd "$(cat dir)" && pwd)/unknown.sh""#, true),
        (r#"sh "$(dirname "$(cat dir)")/unknown.sh""#, true),
        ("sh -c \"echo; tools/$(cat word).sh\"", true),
        ("sh \"$(dirname \"$0\")/lib.sh\"", false),
        (". \"$(dirname \"$0\")\"/lib.sh", false),
        ("sh lib.sh --at=$(date) \"a $(cat word) b\"", false),
        ("sh -c \"echo at $(date)\"", false),
        ("at=tools/$(date).txt; echo", false),
    ] {
        let dir = checkout(&[("main.sh", code), ("lib.sh", "echo"), ("word", "a")]);
        let r = from(dir.path(), "", &["bash", "main.sh"]).unwrap();
        assert_eq!(!r.computed.is_empty(), hides, "{code}: {r:?}");
        let found = r.sources.contains(std::path::Path::new("lib.sh"));
        assert_eq!(found, code.contains("lib.sh"), "{code}: {r:?}");
    }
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
        let seen = from(dir.path(), "", &["bun", "main.ts"]);
        if matches!(why, "git diff" | "--onlyChanged") {
            assert!(seen.unwrap().git_selection, "{code}");
        } else {
            assert!(seen.unwrap_err().contains(why), "{code}");
        }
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

#[test]
fn indirect_options_do_not_erase_shell_or_daemon_evidence() {
    let dir = checkout(&[
        (
            "git.js",
            "const options={shell:true}; spawnSync('git diff --cached --quiet', options)",
        ),
        (
            "engine.js",
            "const env={DOCKER_HOST:'ssh://other'}; const options={env}; spawnSync('docker',['run','image'], options)",
        ),
    ]);
    assert!(from(dir.path(), "", &["node", "git.js"]).unwrap().git);
    assert!(
        with_images(dir.path(), "", &["node", "engine.js"], true)
            .unwrap_err()
            .contains("DOCKER_HOST")
    );
}

#[test]
fn a_selector_in_an_array_or_spread_still_counts() {
    for code in [
        "const args=['diff','--name-only','comparison'];spawnSync('git',args)",
        "const options=['--name-only'];spawnSync('git',['diff',...options,'comparison'])",
        "const options=['--lf'];spawnSync(program,options)",
        "const options={shell:true};spawnSync('git diff --name-only base',options)",
    ] {
        let dir = checkout(&[("entry.js", code)]);
        let seen = from(dir.path(), "", &["node", "entry.js"]);
        if code.contains("--lf") {
            assert!(seen.unwrap_err().contains("--lf"));
        } else {
            assert!(seen.unwrap().git_selection, "{code}");
        }
    }
}

#[test]
fn shadowing_cannot_remove_a_possible_git_launch() {
    for code in [
        "const tool='git';function another(){const tool='node'}spawnSync(tool,['diff','--cached','--quiet'])",
        "function another(){const tool='node'}const tool='git'; spawnSync(tool,['diff','--cached','--quiet'])",
        "const tool='node';function run(tool){ spawnSync(tool,['diff','--cached','--quiet']) } run('git')",
    ] {
        let dir = checkout(&[("entry.js", code)]);
        assert!(
            from(dir.path(), "", &["node", "entry.js"]).unwrap().git,
            "{code}"
        );
    }
}

#[test]
fn shell_defaults_and_options_cannot_hide_git() {
    for code in [
        "release=\"${OVERRIDE:-$(git tag --list blocked)}\"",
        "env -u CI git diff --cached --quiet",
    ] {
        let dir = checkout(&[("entry.sh", code)]);
        assert!(
            from(dir.path(), "", &["sh", "entry.sh"]).unwrap().git,
            "{code}"
        );
    }
}

#[test]
fn opaque_launchers_reach_each_possible_package_task() {
    let dir = checkout(&[
        (
            "package.json",
            r#"{"scripts":{"verify":"git diff --cached --quiet","check all":"git tag"}}"#,
        ),
        (
            "entry.py",
            "import subprocess\nsubprocess.run(['npm','run','verify'],check=True)",
        ),
    ]);
    for argv in [&["python", "entry.py"][..], &["npm", "run", "check all"]] {
        assert!(from(dir.path(), "", argv).unwrap().git, "{argv:?}");
    }
}

#[test]
fn shared_helpers_are_resolved_in_each_callers_directory() {
    for (first, second) in [("a", "b"), ("b", "a")] {
        let code = format!(
            "spawnSync('sh',['../common.sh'],{{cwd:'{first}'}});spawnSync('sh',['../common.sh'],{{cwd:'{second}'}})"
        );
        let dir = checkout(&[
            ("entry.js", &code),
            ("common.sh", "sh guard.sh"),
            ("a/guard.sh", "git diff --cached --quiet"),
            ("b/guard.sh", "true"),
        ]);
        assert!(
            from(dir.path(), "", &["node", "entry.js"]).unwrap().git,
            "{first} then {second}"
        );
    }
}

#[test]
fn a_message_is_inert_only_on_its_own_route() {
    let helper = "export async function lock(root:string, refusal:string){ if (!root) throw new Error(refusal); }";
    let call = "lock(cwd, 'A helper is busy');";
    let dir = checkout(&[
        ("helper", "docker info"),
        ("safe.ts", "throw new Error('helper')"),
        ("indirect.ts", &format!("{helper}\n{call}")),
        (
            "both.ts",
            &format!("{helper}\n{call}\nBun.spawn(['helper']);"),
        ),
        ("opaque.ts", "unresolved('A helper is busy')"),
        (
            "flows.ts",
            "function lock(refusal:string){spawnSync(refusal)} lock('helper')",
        ),
        ("stored.ts", "const msg='helper'; unknown(msg);"),
        ("method.ts", "task.spawn('helper')"),
        (
            "shadow.ts",
            "function f(Error: any){throw new Error('helper')}",
        ),
        (
            "import.ts",
            "import {Error} from './custom';throw new Error('helper')",
        ),
        ("invalid.ts", "throw new Error('helper');const ="),
        (
            "ambiguous.ts",
            "function lock(reason:string){ throw new Error(reason); } function f(lock:any){lock('helper')}",
        ),
        (
            "mixed.ts",
            "throw new Error('helper'); unresolved('helper');",
        ),
    ]);
    let safe = from(dir.path(), "", &["bun", "safe.ts"]).unwrap();
    assert!(safe.words.contains("docker"), "the input route is retained");
    for file in [
        "indirect.ts",
        "both.ts",
        "opaque.ts",
        "flows.ts",
        "stored.ts",
        "mixed.ts",
        "ambiguous.ts",
        "method.ts",
        "shadow.ts",
        "import.ts",
        "invalid.ts",
    ] {
        let reason = from(dir.path(), "", &["bun", file]).unwrap_err();
        assert!(reason.contains("docker"), "{file}: {reason}");
    }
}

#[test]
fn data_arguments_cannot_hide_an_evaluated_default() {
    let dir = checkout(&[]);
    let why = from(
        dir.path(),
        "",
        &["sh", "-c", "echo \"${VAR:-$(docker info)}\""],
    )
    .unwrap_err();
    assert!(why.contains("docker"), "{why}");
    assert!(from(dir.path(), "", &["sh", "-c", "echo 'docker info --lf' >&2"]).is_ok());
}

#[test]
fn common_script_has_two_independent_command_contexts() {
    let dir = checkout(&[
        ("a/check", "git tag"),
        ("b/check", "true"),
        ("common", "sh check"),
    ]);
    let repo = fastgate_workspace::git::Repo::open(dir.path()).unwrap();
    let files = fastgate_cache::files::Files::look(
        &repo,
        &dir.path().join(".git/idx"),
        &Default::default(),
        super::Instant::now() + super::Duration::from_secs(30),
    )
    .unwrap();
    let sources = Default::default();
    let env = Default::default();
    for dirs in [["a", "b"], ["b", "a"]] {
        let commands = dirs.map(|cwd| {
            (
                dir.path().join(cwd),
                vec!["sh".to_owned(), "../common".to_owned()],
                &env,
            )
        });
        assert!(
            super::reach(&sources, &files, Default::default(), commands)
                .unwrap()
                .git
        );
    }
}

#[test]
fn env_split_does_not_swallow_a_literal_program() {
    let words = ["env", "-S", "serve"].map(String::from);
    assert_eq!(super::super::argv::program(&words), ["serve"]);
}

/// A script of the checkout is the same file by its whole path, whoever spells that path: a
/// variable that holds the checkout's place, or a link that leads there.
#[test]
fn a_script_named_by_its_whole_path_is_followed_like_one_named_from_the_top() {
    let dir = checkout(&[
        ("app/entry", "sh ../lib.sh\n"),
        ("lib.sh", "docker info\n"),
        ("call.js", ""),
    ]);
    let top = fastgate_base::path::canonical(dir.path()).expect("the top");
    let beside = tempfile::tempdir().expect("a folder");
    let link = beside.path().join("link");
    fastgate_base::fs::link::symlink(&top, &link).expect("a link");
    let (top, link) = (top.to_str().expect("text"), link.to_str().expect("text"));
    std::fs::write(
        dir.path().join("call.js"),
        format!("require('child_process').spawn('{top}/app/entry', []);"),
    )
    .expect("written");
    let mut missed = Vec::new();
    for argv in [
        &["sh", &format!("{top}/app/entry")][..],
        &["sh", &format!("{link}/app/entry")],
        &["sh", "-c", &format!("sh {top}/app/entry")],
        &["sh", "-c", &format!("cd {top}/app && sh entry")],
        &["sh", "-c", "sh \"$TOP/app/entry\""],
        &["env", "sh", &format!("{top}/./app/../app/entry")],
        &["node", &format!("{top}/call.js")],
        &["node", &format!("{top}/call")],
    ] {
        for cwd in ["", "app"] {
            let found = from(dir.path(), cwd, argv);
            if !found.is_err_and(|why| why.contains("`docker` in `lib.sh`")) {
                missed.push((cwd, argv.join(" ")));
            }
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
    let other = beside.path().join("app/entry");
    let other = ["sh", other.to_str().expect("text")];
    assert!(
        from(dir.path(), "", &other).is_ok(),
        "another folder's file"
    );
}

#[test]
fn path_commands_resolve_the_script_folder_and_checkout_root() {
    for folder in [
        r#"$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"#,
        r#"$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"#,
        r#"$(dirname -- "${BASH_SOURCE[0]}")"#,
        r#"$(dirname "$BASH_SOURCE")"#,
        r#"$(dirname "$(readlink -f "$0")")"#,
        r#"$(dirname "$(realpath -- "$0")")"#,
        r#"$(dirname "$(realpath "$(readlink -f "$0")")")"#,
        r#"$(dirname "$0")"#,
        r#"$(git rev-parse --show-toplevel)/scripts"#,
    ] {
        let code = format!("sh \"{folder}/x.sh\"");
        let root = folder.starts_with("$(git");
        let dir = checkout(&[
            ("tools/start.sh", &code),
            ("tools/x.sh", "true"),
            ("scripts/x.sh", "true"),
            ("tools/scripts/x.sh", "false"),
            ("x.sh", "false"),
        ]);
        let seen = from(dir.path(), "tools", &["bash", "start.sh"]).unwrap();
        assert!(seen.computed.is_empty(), "{code}: {seen:?}");
        let found = |name: &str| seen.sources.contains(std::path::Path::new(name));
        assert_eq!(found("tools/x.sh"), !root, "{code}: {seen:?}");
        assert_eq!(found("scripts/x.sh"), root, "{code}: {seen:?}");
        assert!(
            !found("tools/scripts/x.sh") && !found("x.sh"),
            "{code}: {seen:?}"
        );
    }
}

#[test]
fn a_script_location_in_an_assignment_is_not_an_extra_search_folder() {
    let dir = checkout(&[
        (
            "tools/sub/task.sh",
            r#"top=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
say "try $extra/start.sh"
mkdir -p "$(logs)/run"
[[ -f $(logs)/run/pid ]]
mv "$(base "$dir")/old" new
echo hi > "$(logs)/out"
"#,
        ),
        ("tools/extra/start.sh", "docker info"),
    ]);
    let seen = from(dir.path(), "", &["bash", "tools/sub/task.sh"]).unwrap();
    assert!(seen.computed.is_empty(), "{seen:?}");
    assert_eq!(seen.sources.len(), 1, "{seen:?}");
}

#[test]
fn remote_and_time_dependent_git_queries_keep_no_pass() {
    let dir = checkout(&[]);
    for body in [
        "git fetch origin",
        "git -C . pull",
        "git ls-remote origin",
        "git log --since=yesterday",
        "git log --until now",
        "git show --format=%ar",
        "git log --date=relative",
        "git diff HEAD@{yesterday}",
    ] {
        let why = from(dir.path(), "", &["sh", "-c", body]).unwrap_err();
        assert!(why.contains("git"), "{body}: {why}");
    }
}

#[test]
fn git_options_belong_to_the_command_that_uses_them() {
    let dir = checkout(&[(
        "ask.sh",
        "git rev-parse HEAD\ntest -g file\necho 'try git fetch first'\ngit diff -- x\n",
    )]);
    for args in [
        &["sh", "ask.sh"][..],
        &["vitest", "--changed", "main"],
        &["nx", "affected"],
        &["pre-commit"],
    ] {
        let seen = from(dir.path(), "", args).unwrap().limited(true);
        assert!(seen.git_selection, "{args:?}");
    }
}
