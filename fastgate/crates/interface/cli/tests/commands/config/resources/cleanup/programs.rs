//! A cleanup starts the programs that were found when its service started.
use super::super::manager::Manager;
use super::*;

/// The ways a cleanup names the program `keep`: itself, in a shell command, and in a script.
const FORMS: [&str; 3] = ["[keep, stop.sh]", "[sh, -c, 'keep stop.sh']", "[./retire]"];

const ALL: &str = "\
paths: [start.sh]
custom:
  leaf:
    type: test
    run: ['true']
    reads: []
    resources: [store]
";

/// Starts and ends a service for each of `cleanups` on the search path `search`, where `shebang`
/// starts the script `retire`, and gives the events of each. The last one says which `keep` ran the
/// cleanup. `CHECKOUT` stands for the folder of the project.
fn events_of(
    cleanups: &[&str],
    search: &str,
    shebang: &str,
    made: impl FnOnce(&Path),
) -> Vec<String> {
    let service = |(at, cleanup): (usize, &&str)| {
        format!(
            "  s{at}:\n    env: {{ STORE: 'ROOT/{at}' }}\n    run: [sh, start.sh]\n    \
             cleanup: {cleanup}\n    reads: ['*.sh']\n"
        )
    };
    let services: String = cleanups.iter().enumerate().map(service).collect();
    let services = format!("services:\n{services}");
    let files = [
        (FILE, services.as_str()),
        (".fastgate/boundaries/api.yaml", ALL),
        (
            "start.sh",
            "mkdir \"$STORE\" && echo start > \"$STORE/events\"\n",
        ),
        (
            "stop.sh",
            "echo \"stop ${KEPT-none}\" >> \"$STORE/events\"\n",
        ),
    ];
    let mut said = Vec::new();
    with_files(&files, |p, state, env| {
        let root = p.dir.path();
        let here = |text: &str| text.replace("CHECKOUT", root.to_str().unwrap());
        made(root);
        let retire = format!("#!{}\nexec sh stop.sh\n", here(shebang));
        common::write_script(&root.join("retire"), &retire);
        common::commit(root, "the programs of the project");
        let search = here(search);
        let env = &[env, &[("PATH", search.as_str())]].concat();
        passed(p, RUN, env);
        passed(p, GC, env);
        assert_eq!(workers::kept(p, env), 0, "{cleanups:?}");
        let of = |at: usize| fs::read_to_string(state.join(format!("{at}/events"))).unwrap();
        said = (0..cleanups.len()).map(of).collect();
    });
    said
}

/// The private copy that a cleanup runs in holds no version file, so the manager would choose
/// another version there.
#[test]
fn a_cleanup_keeps_the_version_that_a_manager_chose_in_the_project() {
    let manager = Manager::new();
    let said = events_of(&FORMS, &manager.search, "/usr/bin/env keep", |_| ());
    assert_eq!(said, ["start\nstop 1\n"; 3], "{FORMS:?}");
}

/// One question to the manager serves all copies, because each question starts it.
#[test]
fn a_manager_is_asked_as_often_for_three_copies_as_for_one() {
    const COPIED: &str = "\
services:
  store:
    run: ['true']
    refresh:
      run: [sh, -c, 'echo COPY=one > \"$FASTGATE_ENV\"']
      cleanup: [keep, stop.sh]
    cleanup: ['true']
";
    const EACH: &str = "\
paths: [cases/**]
custom:
  leaf:
    type: test
    run: [cat, '{file}']
    each: [cases/*.txt]
    reads: []
    resources: [store.store: { refresh: each-test }]
";
    let asked = [1, 3].map(|tests| {
        let manager = Manager::new();
        let files = [
            (FILE, COPIED),
            (".fastgate/boundaries/api.yaml", EACH),
            ("stop.sh", "exit 0\n"),
        ];
        with_files(&files, |p, _, env| {
            for test in 0..tests {
                common::write(p.dir.path(), &format!("cases/{test}.txt"), "one");
            }
            common::commit(p.dir.path(), "so many tests");
            passed(
                p,
                RUN,
                &[env, &[("PATH", manager.search.as_str())]].concat(),
            );
        });
        manager.asked()
    });
    assert!(asked[0] > 0 && asked[0] == asked[1], "{asked:?}");
}

/// Only the program that a cleanup names is taken from behind a stand-in without a version. What
/// else is in that folder stays behind the folders before it.
#[test]
fn a_program_behind_a_stand_in_brings_no_neighbour_forward() {
    let manager = Manager::idle();
    let [itself, inline, script] = FORMS;
    let named = "[sh, -c, 'neighbour && keep stop.sh']";
    let cleanups = [itself, inline, script, named];
    let said = events_of(&cleanups, &manager.search, "/usr/bin/env keep", |root| {
        let script = fs::read_to_string(root.join("stop.sh")).unwrap();
        let also = format!("neighbour >> \"$STORE/events\"\n{script}");
        fs::write(root.join("stop.sh"), also).unwrap();
    });
    assert_eq!(said, ["start\nfirst\nstop 2\n"; 4], "{cleanups:?}");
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
fn a_cleanup_starts_the_program_of_a_virtualenv_in_the_project() {
    let installed = tempfile::tempdir().unwrap();
    let program = installed.path().join("keep-1");
    let search = "CHECKOUT/venv/bin:/usr/bin:/bin";
    let said = events_of(&FORMS, search, "CHECKOUT/venv/bin/keep", |root| {
        virtualenv(root, &program);
    });
    assert_eq!(said, ["start\nstop venv\n"; 3], "{FORMS:?}");
}

#[test]
fn a_cleanup_refuses_another_program_behind_the_same_link() {
    fixture(|p, state, env| {
        let root = p.dir.path();
        virtualenv(root, &state.join("keep-1"));
        common::write_script(&state.join("keep-2"), "#!/bin/sh\nexec sh \"$@\"\n");
        let search = format!("{}/venv/bin:/usr/bin:/bin", root.display());
        let env = &[env, &[("PATH", search.as_str())]].concat();
        edit(p, FILE, CLEANUP, "[keep, stop-blue.sh]");
        passed(p, RUN, env);
        let link = root.join("venv/bin/keep");
        let point = |program: &str| {
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(state.join(program), &link).unwrap();
        };
        point("keep-2");
        let told = failed(p, GC, env)["diagnostics"].to_string();
        assert!(told.contains("inputs or program changed"), "{told}");
        assert!(state.join("owner").exists());
        point("keep-1");
        passed(p, GC, env);
        assert!(!state.join("owner").exists());
    });
}

#[test]
fn a_program_that_cannot_be_told_is_named_with_its_line_and_a_way_out() {
    fixture(|p, state, env| {
        let manager = Manager::new();
        manager.choose("removed");
        edit(p, FILE, CLEANUP, "[keep, stop-blue.sh]");
        let env = &[env, &[("PATH", manager.search.as_str())]].concat();
        let (doc, out) = p.json(RUN, env);
        assert_eq!(common::code(&out), 3, "{doc:#}");
        assert_eq!(events(state), "", "{doc:#}");
        let told = doc["diagnostics"].to_string();
        for part in ["`keep`", "store.yaml:7", "names no program", "full path"] {
            assert!(told.contains(part), "{part}: {told}");
        }
    });
}
