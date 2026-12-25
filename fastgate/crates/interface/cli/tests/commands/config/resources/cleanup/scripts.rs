//! Which files of the project a cleanup uses, and which it never does.
use super::*;
use std::os::unix::fs::DirBuilderExt;

/// Each tool is found by another way: behind `env`, in the text of a shell, as the interpreter of a
/// script, and outside the project. That last folder begins with the name of the checkout.
#[test]
fn a_cleanup_runs_the_tools_of_its_own_path_though_the_checkout_lost_them() {
    fixture(|p, state, env| {
        let root = p.dir.path();
        let name = root.file_name().unwrap().to_str().unwrap();
        let beside = tempfile::Builder::new()
            .prefix(&format!("{name}-tools-"))
            .tempdir_in(root.parent().unwrap())
            .unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        let says = |word: &str| format!("#!/bin/sh\necho {word} >> \"$STORE/events\"\n");
        for (tool, text) in [
            (root.join("bin/release-tool"), says("release")),
            (
                root.join("bin/retire-tool"),
                "#!/bin/sh\nexec sh stop-blue.sh\n".into(),
            ),
            (root.join("bin/finish-tool"), says("finish")),
            (root.join("finish"), "#!/usr/bin/env finish-tool\n".into()),
            (beside.path().join("finish-tool"), says("decoy")),
            (beside.path().join("far-tool"), says("far")),
        ] {
            common::write_script(&tool, &text);
        }
        let path = format!(
            "env: {{ PATH: 'bin:{}:/usr/bin:/bin', ",
            beside.path().display()
        );
        edit(p, FILE, "env: { ", &path);
        let lines = "[[env, release-tool], [sh, -c, 'set -eu && : && retire-tool'], [./finish], [far-tool]]";
        let reads = format!("{lines}\n    reads: ['stop-*.sh']");
        edit(p, FILE, CLEANUP, &reads);
        passed(p, RUN, env);

        fs::remove_dir_all(root.join("bin")).unwrap();
        for file in ["finish", "stop-blue.sh", "stop-part.sh"] {
            fs::remove_file(root.join(file)).unwrap();
        }
        passed(p, GC, env);
        assert_eq!(events(state), "start\ntest\nrelease\nstop\nfinish\nfar\n");
        assert!(!state.join("owner").exists());
    });
}

/// Where the home of fastgate is in this project.
const HOME: &str = "state/home";

/// The same service, with the home of fastgate inside the project.
fn home_inside(check: impl FnOnce(&Project, &Path, Env)) {
    fixture(|p, state, env| {
        let home = p.dir.path().join(HOME);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&home)
            .unwrap();
        fs::copy(
            p.home.path().join(".fastgate/fastgate.yaml"),
            home.join("fastgate.yaml"),
        )
        .unwrap();
        let home = ("FASTGATE_HOME", home.to_str().unwrap());
        check(p, state, &[env, &[home]].concat());
    });
}

/// The cleanup runs in a copy of the project's files, and this folder is none of them.
#[test]
fn a_folder_that_a_service_asked_for_keeps_its_place_in_the_cleanup() {
    home_inside(|p, state, env| {
        let asks = "request: { OWNER: name, FOLDER: folder }";
        edit(p, FILE, "request: { OWNER: name }", asks);
        let named = "[sh, 'stop-{kind}.sh', '--state={FOLDER}', '{FOLDER}/handle']";
        edit(p, FILE, CLEANUP, named);
        let first = "set -eu\n";
        let leaves = format!("{first}echo \"$OWNER\" > \"$FOLDER/handle\"\n");
        edit(p, "start.sh", first, &leaves);
        let asked = "test \"$1\" = \"--state=$FOLDER\"\ntest \"$(cat \"$2\")\" = \"$OWNER\"\n";
        edit(p, "stop-blue.sh", first, &format!("{first}{asked}"));
        passed(p, RUN, env);
        passed(p, GC, env);
        assert_eq!(events(state), "start\ntest\nstop\n");
    });
}

#[test]
fn what_fastgate_keeps_in_the_project_is_no_file_of_a_service() {
    home_inside(|p, state, env| {
        let input = p.dir.path().join("stop.json");
        fs::write(&input, "first").unwrap();
        let reads = "    reads: ['**/stop.json']\n    export:";
        edit(p, FILE, "    export:", reads);
        passed(p, RUN, env);
        // The running service has a file of this name in the home.
        common::assert_reused(&passed(p, RUN, env), &["api.leaf"]);
        passed(p, GC, env);
        fs::write(&input, "second").unwrap();
        passed(p, RUN, env);
        passed(p, GC, env);
        assert_eq!(events(state), "start\ntest\nstop\n".repeat(2));

        let script = format!("{HOME}/resources/other.sh");
        fs::write(p.dir.path().join(&script), OTHER).unwrap();
        edit(p, FILE, CLEANUP, &format!("[sh, {script}]"));
        let told = refused(p, state, env);
        assert!(told.contains("verified project files"), "{told}");
    });
}
