//! A command target with `database`: the whole command runs on one fresh copy, and a per-file
//! target gives each file's launch a copy of its own. Every launch sees the copy and no other
//! database, and the pass rests on what the database gives.

use super::Starter;
use super::target::{Project, connect, dir_of, saw, try_connect};
use crate::common::{assert_json_exit, assert_reused, commit};

/// Writes what the launch named `$1` sees, and waits until the test lets it go on.
const CASE: &str = r#"name=$(basename "$1")
out="$SEEN/$name"
for v in APP_URL DATABASE_URL PGHOST PGPORT PGSERVICE OTHER OWN; do
    eval "printf '%s\n' \"\${$v:-}\""
done > "$out.part"
mv "$out.part" "$out"
while [ -e "$SEEN/hold" ]; do sleep 0.01; done
"#;

/// The command target `whole` and the per-file target `files`, both on the database `d`.
fn commands(project: &Project) {
    project.write("case.sh", CASE);
    for file in ["cases/one.txt", "cases/two.txt"] {
        project.write(file, "");
    }
    let env = "env = { OWN = \"own\", OTHER = \"postgres://dev@127.0.0.1:1/dev\" }";
    let targets = format!(
        "[target.whole]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
         command = [\"sh\", \"case.sh\", \"whole\"]\n{env}\n\n\
         [target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
         per-file = {{ files = [\"cases/*.txt\"], command = [\"sh\", \"case.sh\", \"{{file}}\"] }}\n{env}\n\n\
         [cache]"
    );
    project.configure("[cache]", &targets);
    commit(dir_of(project), "command targets on the database");
}

#[test]
fn each_launch_runs_on_a_fresh_copy_and_its_pass_rests_on_that_alone() {
    let project = Project::new();
    commands(&project);
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let mut command = project.command(&["run", "whole", "files"]);
    // An inherited `OWN` that leads to a database hides nothing: the target's own value wins.
    let command = command
        .env("PGSERVICE", "dev")
        .env("DATABASE_URL", "postgres://dev/dev")
        .env("OWN", "postgres://localhost/dev");
    let mut starter = Starter::spawn(command, dir_of(&project));
    let names = ["whole", "one.txt", "two.txt"];
    for name in names {
        starter.wait_for(&project.seen.join(name), "every launch to run at once");
    }
    let seen: Vec<_> = names.iter().map(|name| saw(&project, name)).collect();
    for (launch, name) in seen.iter().zip(names) {
        assert_eq!(launch[0], launch[1], "{name}: both names lead to the copy");
        assert_eq!(launch[2], "127.0.0.1", "{name}");
        assert_eq!(
            launch[4..],
            ["", "", "own", ""],
            "{name}: no other database"
        );
    }
    let urls: std::collections::BTreeSet<_> = seen.iter().map(|launch| &launch[0]).collect();
    assert_eq!(urls.len(), names.len(), "each launch has its own copy");
    let schema = seen[0][0].rsplit("%3D").next().unwrap();
    connect(&seen[0][0])
        .execute(&format!("CREATE TABLE {schema}.only_in_whole ()"))
        .unwrap();
    let count = "SELECT count(*) FROM pg_class WHERE relname = 'only_in_whole'";
    for (launch, found) in seen.iter().zip(["1", "0", "0"]) {
        let rows = connect(&launch[0]).query(count).unwrap();
        assert_eq!(rows[0][0].as_deref(), Some(found));
    }
    std::fs::remove_file(project.seen.join("hold")).unwrap();
    assert!(starter.finish().status.success());
    // No launch sees the connection settings around the run, so a change to them alone keeps the
    // passes, and a change to what the database is made from does not. The run that waited above
    // left its passes other files to rest on.
    let again = |service: &str| {
        let mut command = project.command(&["run", "whole", "files", "--json"]);
        command.env("PGSERVICE", service);
        command.env(
            "DATABASE_URL",
            format!("postgres://{service}@127.0.0.1:1/dev"),
        );
        assert_json_exit(&command.output().unwrap(), 0)
    };
    again("first");
    assert_reused(&again("second"), &["whole", "files"]);
    project.write("m.sql", "-- another");
    let report = again("second");
    for name in ["whole", "files"] {
        let row = crate::common::target(&report, name);
        assert_ne!(row["cache"]["state"], "reused", "{name}: {report}");
    }
    project.assert_nothing_left();
}

/// A step of a `parts` target above the command can read the connection settings around the run,
/// so a change to them alone reruns the command and its step. A `PGSERVICE` of the command's own
/// hides the inherited one from the command, but not from the step.
#[test]
fn a_connection_a_parent_step_reads_stays_in_the_key() {
    let project = Project::new();
    commands(&project);
    let suite = "[target.suite]\nboundary = 'fixture'\nrunner = 'parts'\nparts = ['whole']\n\
        needs = ['check']\n[step.check]\ncommand = ['sh', '-c', 'test \"$PGSERVICE\" = first']\n\n[cache]";
    project.configure("[cache]", suite);
    let whole = "[target.whole]\nboundary = 'fixture'\n";
    project.configure(whole, &format!("{whole}selection = 'opt-in'\n"));
    let run = |service: &str| {
        let mut command = project.command(&["run", "suite", "--json"]);
        command.env("PGSERVICE", service).output().unwrap()
    };
    for masked in [false, true] {
        if masked {
            project.configure("{ OWN = \"own\"", "{ PGSERVICE = \"fixed\", OWN = \"own\"");
        }
        commit(
            dir_of(&project),
            "a parts target whose step reads the service",
        );
        assert_json_exit(&run("first"), 0);
        crate::common::assert_step_blocked(&run("second"), "check", "suite");
    }
    project.assert_nothing_left();
}

/// A copy's hook runs with the variables of the run that its launch gets, such as the run's own
/// folder, for a whole command and for each file alike.
#[test]
fn a_hook_sees_the_run_folder_its_launch_sees() {
    let project = Project::new();
    project.write(
        "hook.sh",
        "printf '%s' \"$FASTGATE_RUN_DIR\" > \"$SEEN/hook-$(basename \"$FASTGATE_DB_CASE\")\"\n",
    );
    project.write(
        "folder.sh",
        "printf '%s' \"$FASTGATE_RUN_DIR\" > \"$SEEN/case-$(basename \"$1\")\"\n",
    );
    project.write("cases/one.txt", "");
    let env = "env = { APP_URL = \"{url}\" }";
    let hook = "after-copy = { command = [\"sh\", \"hook.sh\"] }";
    project.configure(env, &format!("{env}\n{hook}"));
    let targets = "[target.whole]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        command = [\"sh\", \"folder.sh\", \"whole\"]\n\n\
        [target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        per-file = { files = [\"cases/*.txt\"], command = [\"sh\", \"folder.sh\", \"{file}\"] }\n\n\
        [cache]";
    project.configure("[cache]", targets);
    commit(dir_of(&project), "a hook that writes the run folder");
    let out = project
        .command(&["run", "whole", "files", "--json"])
        .output()
        .unwrap();
    assert_json_exit(&out, 0);
    let read = |name: &str| std::fs::read_to_string(project.seen.join(name)).unwrap();
    for launch in ["whole", "one.txt"] {
        let case = read(&format!("case-{launch}"));
        assert!(!case.is_empty(), "{launch}: the case sees the run folder");
        assert_eq!(read(&format!("hook-{launch}")), case, "{launch}");
    }
    project.assert_nothing_left();
}

/// Writes a failing JUnit report whose case name, message and detail carry the copy's password.
const LEAKS: &str = r#"printf '%s' "$PGPASSWORD" > "$SEEN/password"
printf '<testsuite><testcase name="case %s"><failure message="bad %s">detail %s</failure></testcase></testsuite>' \
    "$PGPASSWORD" "$PGPASSWORD" "$PGPASSWORD" > "$FASTGATE_JUNIT"
exit 1
"#;

/// A JUnit report that names the copy's password shows it nowhere: not in the progress, the
/// report, the log, the last failures, or any file the run keeps.
#[test]
fn a_report_that_names_its_copy_password_keeps_it_nowhere() {
    let project = Project::new();
    project.write("leaks.sh", LEAKS);
    project.write("cases/one.txt", "");
    let targets = "[target.whole]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        junit = true\ncommand = [\"sh\", \"leaks.sh\"]\n\n\
        [target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\njunit = true\n\
        per-file = { files = [\"cases/*.txt\"], command = [\"sh\", \"leaks.sh\", \"{file}\"] }\n\n\
        [cache]";
    project.configure("[cache]", targets);
    commit(dir_of(&project), "reports that name their copy's password");
    for target in ["whole", "files"] {
        let out = project
            .command(&["run", target, "--json"])
            .output()
            .unwrap();
        let report = assert_json_exit(&out, 1);
        let password = std::fs::read_to_string(project.seen.join("password")).unwrap();
        assert!(password.len() >= 16, "{password}");
        assert!(
            report.to_string().contains("[redacted]"),
            "{target}: the failure is told, masked"
        );
        let last = project.command(&["last", "--failed"]).output().unwrap();
        for (what, out) in [("run", &out), ("last --failed", &last)] {
            let printed = [&out.stdout[..], &out.stderr[..]].concat();
            assert!(!contains(&printed, &password), "{target}: {what} shows it");
        }
        let home = project.home();
        let db = fastgate_store::Area::Db.path(&home);
        let runtime = project.sample.runtime();
        for file in files_under(&[&home, &runtime], &[&db, &project.seen]) {
            let bytes = std::fs::read(&file).unwrap_or_default();
            assert!(!contains(&bytes, &password), "{target}: {}", file.display());
        }
    }
    project.assert_nothing_left();
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

/// Every file under `roots`, leaving out the folders in `skip`.
fn files_under(roots: &[&std::path::Path], skip: &[&std::path::Path]) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut folders: Vec<_> = roots.iter().map(|root| root.to_path_buf()).collect();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if skip.iter().any(|gone| path.starts_with(gone)) {
                continue;
            }
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                found.push(path);
            }
        }
    }
    found
}

/// In strict mode a copy's hook sees no variable that its launch and the pass key do not: one
/// they leave out is absent from both, and once `pass-env` names it, both see it and a change to
/// it runs the target again.
#[test]
fn a_strict_hook_sees_only_what_its_launch_and_its_key_see() {
    let project = Project::new();
    project.write(
        "variant.sh",
        "printf '%s' \"${FIXTURE_VARIANT:-unset}\" > \"$SEEN/$1\"\n",
    );
    let env = "env = { APP_URL = \"{url}\" }";
    let hook = "after-copy = { command = [\"sh\", \"variant.sh\", \"hook\"] }";
    project.configure(env, &format!("{env}\n{hook}"));
    let target = "[target.whole]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        command = [\"sh\", \"variant.sh\", \"case\"]\n\n[cache]";
    project.configure("[cache]", target);
    let strict = "[cache]\nenv-mode = 'strict'\npass-env = ['SEEN']";
    project.configure("[cache]", strict);
    commit(
        dir_of(&project),
        "a strict command whose hook reads a variable",
    );
    let run = |variant: &str| {
        let mut command = project.command(&["run", "whole", "--json"]);
        let out = command.env("FIXTURE_VARIANT", variant).output().unwrap();
        let report = assert_json_exit(&out, 0);
        let read = |name: &str| std::fs::read_to_string(project.seen.join(name)).unwrap();
        (report, read("hook"), read("case"))
    };
    let (_, hook, case) = run("a");
    assert_eq!((hook.as_str(), case.as_str()), ("unset", "unset"));
    project.configure(
        "pass-env = ['SEEN']",
        "pass-env = ['SEEN', 'FIXTURE_VARIANT']",
    );
    commit(dir_of(&project), "the variable is passed");
    let (_, hook, case) = run("a");
    assert_eq!((hook.as_str(), case.as_str()), ("a", "a"));
    let (report, hook, _) = run("b");
    let row = crate::common::target(&report, "whole");
    assert_ne!(row["cache"]["state"], "reused", "{report}");
    assert_eq!(hook, "b");
    project.assert_nothing_left();
}

/// On a server with room for one copy, a copy whose drop failed once is dropped again at once, so
/// the next file finds room, and the failure still keeps the target from a pass. One that cannot be
/// dropped at all, or whose failed setup cannot be cleaned up, strands its room, so a launch already
/// waiting for room stops at once, and a later one never waits.
#[test]
fn a_copy_that_is_not_dropped_gives_its_room_back_or_stops_every_wait_for_it() {
    let project = Project::new();
    project.write("copy.sh", "true\n");
    project.write("drop.sh", "true\n");
    let hooks = "after-copy = { command = [\"sh\", \"copy.sh\"] }\n\
        before-drop = { command = [\"sh\", \"drop.sh\"] }";
    room_for_one(&project, hooks);
    files_at_once(&project, false);
    commit(dir_of(&project), "hooks on a server with room for one copy");
    let run = |flags: &[&str]| {
        let out = project
            .command(&[&["run", "files", "--json"][..], flags].concat())
            .output()
            .unwrap();
        assert_json_exit(&out, 3).to_string()
    };
    project.write(
        "drop.sh",
        "test -e \"$SEEN/tried\" || { touch \"$SEEN/tried\"; exit 4; }\n",
    );
    for flags in [&[][..], &["--no-fail-fast"]] {
        let _ = std::fs::remove_file(project.seen.join("tried"));
        let report = run(flags);
        assert!(report.contains("before-drop"), "{report}");
        for file in ["one.txt", "two.txt"] {
            let ran = project.seen.join(format!("ran-{file}"));
            assert!(ran.exists(), "{flags:?}: {file} ran: {report}");
            std::fs::remove_file(ran).unwrap();
        }
        project.assert_nothing_left();
    }
    let stranded = |why: &str| {
        let began = std::time::Instant::now();
        let report = run(&["--no-fail-fast"]);
        assert!(report.contains("gives no more copies"), "{why}: {report}");
        // For room that can still come a launch waits as long as its target may take.
        let at_once = began.elapsed() < std::time::Duration::from_secs(40);
        assert!(at_once, "{why}: {:?}", began.elapsed());
        // The next run needs the room that this one's copy still holds.
        project.write("drop.sh", "true\n");
        let out = project.command(&["db", "gc", "--json"]).output().unwrap();
        assert_json_exit(&out, 0);
        project.assert_nothing_left();
        project.write("drop.sh", "exit 4\n");
    };
    project.write("drop.sh", "exit 4\n");
    stranded("one file after the other");
    project.configure("parallel = false", "parallel = true");
    commit(dir_of(&project), "two files at once");
    stranded("a file that waits for the other's room");
    project.configure("parallel = true", "parallel = false");
    project.write("copy.sh", "exit 5\n");
    commit(dir_of(&project), "a setup that fails");
    stranded("a failed setup");
}

/// A case whose client retries a refused connection and then fails with a plain timeout of its own
/// could not run: the server logged the refusal for the case's role, so FG7022 names the limit.
#[test]
fn a_case_whose_client_swallowed_a_refusal_could_not_run() {
    let project = Project::new();
    commands(&project);
    let swallowed = format!("{CASE}echo 'the client timed out after 10s' >&2\nexit 1\n");
    project.write("case.sh", &swallowed);
    project.configure(
        "env = { APP_URL",
        "connections-per-case = 1\nenv = { APP_URL",
    );
    commit(dir_of(&project), "a client that swallows a refusal");
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let mut command = project.command(&["run", "whole", "--json"]);
    let mut starter = Starter::spawn(&mut command, dir_of(&project));
    starter.wait_for(&project.seen.join("whole"), "the launch to run");
    let url = &saw(&project, "whole")[0];
    let held = connect(url);
    let refused = try_connect(url)
        .err()
        .expect("the role holds one connection");
    assert!(refused.to_string().contains("53300"), "{refused}");
    drop(held);
    std::fs::remove_file(project.seen.join("hold")).unwrap();
    let out = starter.finish();
    assert_eq!(out.status.code(), Some(3), "a refused case could not run");
    let last = project.command(&["last", "--json"]).output().unwrap();
    let text = String::from_utf8_lossy(&last.stdout);
    assert!(text.contains("FG7022"), "{text}");
    assert!(text.contains("connections-per-case"), "{text}");
    assert!(text.contains("case `whole`"), "{text}");
}

/// A refusal of the copy's role outside its launch, such as in an `after-copy` hook that retried
/// and passed, is not the case's. A case that then fails on its own stays a plain failure, also when
/// its output reads like a refused connection: only the server's own refusal of the case is one.
#[test]
fn a_refusal_outside_the_launch_leaves_a_plain_failure() {
    let project = Project::new();
    commands(&project);
    let failing = format!(
        "{CASE}echo 'test rejects_too_many_connections ... FAILED'\n\
         echo 'FATAL: zu viele Verbindungen für Rolle (SQLSTATE 53300)' >&2\nexit 1\n"
    );
    project.write("case.sh", &failing);
    let hook = "printf '%s' \"$APP_URL\" > \"$SEEN/hook.part\"\nmv \"$SEEN/hook.part\" \"$SEEN/hook\"\n\
        while [ -e \"$SEEN/hook-hold\" ]; do sleep 0.01; done\n";
    project.write("hook.sh", hook);
    let declared = "connections-per-case = 1\n\
        after-copy = { command = [\"sh\", \"hook.sh\"] }\nenv = { APP_URL";
    project.configure("env = { APP_URL", declared);
    commit(dir_of(&project), "a hook refused a connection");
    std::fs::write(project.seen.join("hook-hold"), "").unwrap();
    let mut command = project.command(&["run", "whole", "--json"]);
    let mut starter = Starter::spawn(&mut command, dir_of(&project));
    let hook_saw = project.seen.join("hook");
    starter.wait_for(&hook_saw, "the after-copy hook to run");
    let url = std::fs::read_to_string(&hook_saw).unwrap();
    let held = connect(&url);
    let refused = try_connect(&url)
        .err()
        .expect("the role holds one connection");
    assert!(refused.to_string().contains("53300"), "{refused}");
    drop(held);
    std::fs::remove_file(project.seen.join("hook-hold")).unwrap();
    let out = starter.finish();
    assert_eq!(out.status.code(), Some(1), "the case failed on its own");
    let last = project.command(&["last", "--json"]).output().unwrap();
    let text = String::from_utf8_lossy(&last.stdout);
    assert!(!text.contains("FG7022"), "{text}");
}

/// A server with room for one copy, and `hooks` added to the database `d`: ten connections leave
/// six beside the reserved ones, and the target's registration and one case of three with its
/// broker's connection take five.
fn room_for_one(project: &Project, hooks: &str) {
    let declared = format!("{hooks}\nconnections-per-case = 3\nenv = {{ APP_URL");
    project.configure("env = { APP_URL", &declared);
    let file = project.home().join("fastgate.toml");
    let limits = crate::common::project_text(&file).unwrap() + "max-connections = 10\n";
    std::fs::write(file, limits).unwrap();
}

/// A per-file target on the database whose files run side by side when it is `parallel`.
fn files_at_once(project: &Project, parallel: bool) {
    project.write("mark.sh", "touch \"$SEEN/ran-$(basename \"$1\")\"\n");
    for file in ["cases/one.txt", "cases/two.txt"] {
        project.write(file, "");
    }
    let target = format!(
        "[target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
         parallel = {parallel}\ntimeout = \"90s\"\n\
         per-file = {{ files = [\"cases/*.txt\"], command = [\"sh\", \"mark.sh\", \"{{file}}\"] }}\n\n\
         [cache]"
    );
    project.configure("[cache]", &target);
}

/// A command gets what is left of its target's time once its copy is ready, not the whole time
/// again: a copy that takes most of it leaves the command too little to pass.
#[test]
fn a_command_gets_only_the_time_its_copy_left() {
    let project = Project::new();
    project.write("slow.sh", "sleep 4\n");
    let env = "env = { APP_URL = \"{url}\" }";
    let hook = "after-copy = { command = [\"sh\", \"slow.sh\"] }";
    project.configure(env, &format!("{env}\n{hook}"));
    let target = "[target.whole]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        timeout = \"6s\"\ncommand = [\"sh\", \"slow.sh\"]\n\n[cache]";
    project.configure("[cache]", target);
    commit(
        dir_of(&project),
        "a slow copy and a command that needs as long",
    );
    let out = project
        .command(&["run", "whole", "--json"])
        .output()
        .unwrap();
    // The command times out, or the copy took all the time and it never starts; it never passes.
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(matches!(out.status.code(), Some(1 | 3)), "{report}");
    let row = crate::common::target(&report, "whole");
    assert_ne!(row["status"], "passed", "{report}");
    project.assert_nothing_left();
}
