//! A stop starts the programs that were found when its resource started.
use super::super::manager::Manager;
use super::*;

/// The ways a stop names the program `keep`: itself, in a shell command, and in a script.
const FORMS: [&str; 3] = ["[keep, stop.sh]", "[sh, -c, 'keep stop.sh']", "[./retire]"];

/// Runs a resource for each of `stops` on the search path `search`, where `shebang` starts the script
/// `retire`, and gives the events of each. The last one says which `keep` ran the stop.
fn events(stops: &[&str], search: &str, shebang: &str, made: impl FnOnce(&Path)) -> Vec<String> {
    let mut said = Vec::new();
    fixture(|p, path, env| {
        let root = p.dir.path();
        made(root);
        let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
        let script = read("stop.sh").replace("echo stop", "echo \"stop ${KEPT-none}\"");
        fs::write(root.join("stop.sh"), script).unwrap();
        let shebang = shebang.replace("ROOT", root.to_str().unwrap());
        common::write_script(
            &root.join("retire"),
            &format!("#!{shebang}\nexec sh stop.sh\n"),
        );
        let resource = read(".fastgate/resources/store.yaml");
        let boundary = read(".fastgate/boundaries/api.toml");
        let client = read("client.sh");
        let mut words = vec!["run".to_owned(), "--json".to_owned()];
        for (at, stop) in stops.iter().enumerate() {
            let store = path.join(at.to_string());
            fs::create_dir(&store).unwrap();
            let own = |text: &str| text.replace(path.to_str().unwrap(), store.to_str().unwrap());
            let own_client = |text: &str| text.replace("client.sh", &format!("client-{at}.sh"));
            for (file, text) in [
                (
                    format!(".fastgate/resources/store-{at}.yaml"),
                    own(&resource).replace("[sh, stop.sh]", stop),
                ),
                (
                    format!(".fastgate/boundaries/api-{at}.toml"),
                    own_client(&boundary)
                        .replace("'store'", &format!("'store-{at}'"))
                        .replace("target.leaf", &format!("target.leaf-{at}")),
                ),
                (format!("client-{at}.sh"), own(&client)),
            ] {
                fs::write(root.join(file), text).unwrap();
            }
            words.push(format!("leaf-{at}"));
        }
        common::commit(root, "a resource for each stop");
        let search = search.replace("ROOT", root.to_str().unwrap());
        let words: Vec<_> = words.iter().map(String::as_str).collect();
        let (doc, out) = p.json(&words, &[env, &[("PATH", &search)]].concat());
        assert!(out.status.success(), "{stops:?}: {doc:#}");
        let area = p.home.path().join(".fastgate/resources");
        assert_eq!(fs::read_dir(area).unwrap().count(), 0, "{stops:?}");
        let events = |at: usize| path.join(at.to_string()).join("events");
        let each = (0..stops.len()).map(|at| fs::read_to_string(events(at)).unwrap());
        said = each.collect();
    });
    said
}

/// The private copy that a stop runs in holds no version file, so the manager would choose
/// another version there.
#[test]
fn stop_keeps_the_version_that_a_manager_chose_in_the_project() {
    let manager = Manager::new();
    let said = events(&FORMS, &manager.search, "/usr/bin/env keep", |_| ());
    assert_eq!(said, ["start\ntest\nstop 1\n"; 3], "{FORMS:?}");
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
            let text = text.replace("[target.leaf]", "[target.leaf]\nparallel=true");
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

/// Only the program that a stop names is taken from behind a stand-in without a version. What else
/// is in that folder stays behind the folders before it.
#[test]
fn a_program_behind_a_stand_in_brings_no_neighbour_forward() {
    let manager = Manager::idle();
    let [itself, inline, script] = FORMS;
    let named = "[sh, -c, 'neighbour && keep stop.sh']";
    let stops = [itself, inline, script, named];
    let said = events(&stops, &manager.search, "/usr/bin/env keep", |root| {
        let script = fs::read_to_string(root.join("stop.sh")).unwrap();
        let also = "neighbour >> \"$STORE/events\"\necho stop";
        fs::write(root.join("stop.sh"), script.replace("echo stop", also)).unwrap();
    });
    assert_eq!(said, ["start\ntest\nfirst\nstop 2\n"; 4], "{stops:?}");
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
    let search = "ROOT/venv/bin:/usr/bin:/bin";
    let said = events(&FORMS, search, "ROOT/venv/bin/keep", |root| {
        virtualenv(root, &program)
    });
    assert_eq!(said, ["start\ntest\nstop venv\n"; 3], "{FORMS:?}");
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

/// A manager finds its versions through some variables. When a step gives each copy its own value of
/// one, nobody can tell the program behind a stand-in, so nothing is reused and no stop is promised.
#[test]
fn a_home_of_its_own_for_each_copy_leaves_a_managers_choice_open() {
    let manager = Manager::new();
    let own = "[keep, start.sh]\n    env:\n      HOME: '{dir}/own'";
    fixture(|p, path, env| {
        change(p, |s| s.replace("[sh, start.sh]\n    env:", own));
        let env = [env, &[("PATH", manager.search.as_str())]].concat();
        for _ in 0..2 {
            let (doc, out) = p.json(RUN, &env);
            assert!(out.status.success(), "{doc:#}");
            let cache = &doc["targets"][0]["cache"];
            assert_eq!(cache["state"], "fresh", "{doc:#}");
            assert!(cache.to_string().contains("`HOME`"), "{doc:#}");
        }
        let own = own.replace("start.sh", "stop.sh");
        change(p, |s| s.replace("[sh, stop.sh]\n    env:", &own));
        let (doc, out) = p.json(RUN, &env);
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        assert!(!path.join("owner").exists());
        let said = doc["diagnostics"].to_string();
        for part in ["`keep`", "`HOME`", "full path"] {
            assert!(said.contains(part), "{part}: {said}");
        }
    });
}
