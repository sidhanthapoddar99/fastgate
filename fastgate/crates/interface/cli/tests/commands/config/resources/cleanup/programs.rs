//! A stop starts the programs that were found when its resource started.
use super::super::manager::Manager;
use super::*;

/// The ways a stop names the program `keep`: itself, in a shell command, and in a script.
const FORMS: [&str; 3] = ["[keep, stop.sh]", "[sh, -c, 'keep stop.sh']", "[./retire]"];

/// Runs a resource with `stop` on the search path `search`, where `shebang` starts the script
/// `retire`, and gives its events. The last one says which `keep` ran the stop.
fn events(stop: &str, search: &str, shebang: &str, made: impl FnOnce(&Path)) -> String {
    let mut said = String::new();
    fixture(|p, path, env| {
        let root = p.dir.path();
        made(root);
        let script = fs::read_to_string(root.join("stop.sh")).unwrap();
        let script = script.replace("echo stop", "echo \"stop ${KEPT-none}\"");
        fs::write(root.join("stop.sh"), script).unwrap();
        let shebang = shebang.replace("ROOT", root.to_str().unwrap());
        common::write_script(
            &root.join("retire"),
            &format!("#!{shebang}\nexec sh stop.sh\n"),
        );
        change(p, |s| s.replace("[sh, stop.sh]", stop));
        let search = search.replace("ROOT", root.to_str().unwrap());
        let (doc, out) = p.json(RUN, &[env, &[("PATH", &search)]].concat());
        assert!(out.status.success(), "{stop}: {doc:#}");
        said = fs::read_to_string(path.join("events")).unwrap();
    });
    said
}

/// The private copy that a stop runs in holds no version file, so the manager would choose
/// another version there.
#[test]
fn stop_keeps_the_version_that_a_manager_chose_in_the_project() {
    let manager = Manager::new();
    for stop in FORMS {
        let said = events(stop, &manager.search, "/usr/bin/env keep", |_| ());
        assert_eq!(said, "start\ntest\nstop 1\n", "{stop}");
    }
}

/// Every copy has a stop plan of its own, and one question to the manager serves them all.
#[test]
fn a_manager_is_asked_as_often_for_three_copies_as_for_one() {
    let asked = [1, 3].map(|copies| {
        let manager = Manager::new();
        fixture(|p, _, env| {
            let root = p.dir.path();
            for script in ["client.sh", "stop.sh"] {
                fs::write(root.join(script), "exit 0").unwrap();
            }
            let api = root.join(".fastgate/boundaries/api.toml");
            let text = fs::read_to_string(&api).unwrap();
            let text = text.replace("[target.leaf]", "[target.leaf]\nthreads=3");
            fs::write(&api, text).unwrap();
            change(p, |_| {
                format!(
                    "inputs: [stop.sh]\ncopies: {copies}\nstart:\n  - run: ['true']\nready:\n  - run: ['true']\nstop:\n  - run: [keep, stop.sh]\n"
                )
            });
            let env = [env, &[("PATH", manager.search.as_str())]].concat();
            let (doc, out) = p.json(RUN, &env);
            assert!(out.status.success(), "{doc:#}");
        });
        manager.asked()
    });
    assert!(asked[0] > 0 && asked[0] == asked[1], "{asked:?}");
}

#[test]
fn stop_goes_past_a_stand_in_that_has_no_version() {
    let manager = Manager::idle();
    for stop in FORMS {
        let said = events(stop, &manager.search, "/usr/bin/env keep", |_| ());
        assert_eq!(said, "start\ntest\nstop 2\n", "{stop}");
    }
}

/// A virtualenv in the project: a link to an installed program, which reads the files around it.
fn virtualenv(root: &Path, program: &Path) {
    fs::create_dir_all(root.join("venv/bin")).unwrap();
    fs::write(root.join("venv/name"), "venv").unwrap();
    common::write_script(
        program,
        "#!/bin/sh\nKEPT=$(cat \"$(dirname \"$0\")/../name\") exec sh \"$@\"\n",
    );
    std::os::unix::fs::symlink(program, root.join("venv/bin/keep")).unwrap();
}

#[test]
fn stop_starts_the_program_of_a_virtualenv_in_the_project() {
    let installed = tempfile::tempdir().unwrap();
    let program = installed.path().join("keep-1");
    for stop in FORMS {
        let search = "ROOT/venv/bin:/usr/bin:/bin";
        let said = events(stop, search, "ROOT/venv/bin/keep", |root| {
            virtualenv(root, &program)
        });
        assert_eq!(said, "start\ntest\nstop venv\n", "{stop}");
    }
}

#[test]
fn stop_refuses_another_program_behind_the_same_link() {
    fixture(|p, path, env| {
        let root = p.dir.path();
        virtualenv(root, &path.join("keep-1"));
        let search = format!("{}/venv/bin:/usr/bin:/bin", root.display());
        let env = [env, &[("PATH", &search)]].concat();
        change(p, |s| s.replace("[sh, stop.sh]", "[keep, stop.sh]"));
        fs::write(path.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, &env).status.success() && path.join("owner").exists());
        fs::remove_file(path.join("blocked")).unwrap();
        let link = root.join("venv/bin/keep");
        let point = |program: &str| {
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(path.join(program), &link).unwrap();
        };
        common::write_script(&path.join("keep-2"), "#!/bin/sh\nexec sh \"$@\"\n");
        point("keep-2");
        let (gc, out) = p.json(GC, &env);
        assert!(!out.status.success() && path.join("owner").exists(), "{gc}");
        point("keep-1");
        let (gc, out) = p.json(GC, &env);
        assert!(out.status.success() && !path.join("owner").exists(), "{gc}");
    });
}

#[test]
fn a_program_that_cannot_be_told_is_named_with_its_step_and_a_way_out() {
    fixture(|p, path, env| {
        let manager = Manager::new();
        manager.choose("removed");
        change(p, |s| s.replace("[sh, stop.sh]", "[keep, stop.sh]"));
        let env = [env, &[("PATH", manager.search.as_str())]].concat();
        let (doc, out) = p.json(RUN, &env);
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        assert!(!path.join("owner").exists());
        let said = doc["diagnostics"].to_string();
        for part in ["`keep`", "store.yaml:7", "names no program", "full path"] {
            assert!(said.contains(part), "{part}: {said}");
        }
    });
}

/// The pass holds the program that the manager starts, so a new choice runs the target again. A
/// value that each copy has for itself chooses no version.
#[test]
fn a_pass_is_kept_behind_a_stand_in_and_follows_its_choice() {
    for manager in [Manager::new(), Manager::idle()] {
        fixture(|p, _, env| {
            change(p, |s| {
                s.replace(
                    "[sh, start.sh]\n    env:",
                    "[keep, start.sh]\n    env:\n      OWN: '{dir}'",
                )
            });
            let env = [env, &[("PATH", manager.search.as_str())]].concat();
            for state in ["fresh", "reused"] {
                let (doc, out) = p.json(RUN, &env);
                assert!(out.status.success(), "{doc:#}");
                assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc:#}");
            }
            manager.choose("3");
            let (doc, out) = p.json(RUN, &env);
            assert!(out.status.success(), "{doc:#}");
            assert_eq!(doc["targets"][0]["cache"]["state"], "fresh", "{doc:#}");
        });
    }
}
