//! A command target with `database`: the whole command runs on one fresh copy, and a per-file
//! target gives each file's launch a copy of its own. Every launch sees the copy and no other
//! database, and the pass rests on what the database gives.

use super::Starter;
use super::target::{Project, assert_no_password, connect, dir_of, saw, try_connect};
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
fn each_launch_runs_on_a_fresh_copy_of_its_own() {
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
    project.assert_nothing_left();
}

#[test]
fn a_command_pass_rests_on_what_the_database_gives() {
    let project = Project::new();
    commands(&project);
    let run = || {
        project
            .command(&["run", "whole", "files", "--json"])
            .output()
            .unwrap()
    };
    assert_json_exit(&run(), 0);
    let report = assert_json_exit(&run(), 0);
    assert_reused(&report, &["whole", "files"]);
    project.write("m.sql", "-- another");
    let report = assert_json_exit(&run(), 0);
    for name in ["whole", "files"] {
        let row = crate::common::target(&report, name);
        assert_ne!(row["cache"]["state"], "reused", "{name}: {report}");
    }
    project.assert_nothing_left();
}

/// Connection settings around the run never reach a command bound to its copy, so a change to
/// them alone keeps the pass.
#[test]
fn a_connection_no_launch_sees_keeps_the_pass() {
    let project = Project::new();
    commands(&project);
    let run = |service: &str| {
        let mut command = project.command(&["run", "whole", "files", "--json"]);
        command.env("PGSERVICE", service).env(
            "DATABASE_URL",
            format!("postgres://{service}@127.0.0.1:1/{service}"),
        );
        command.output().unwrap()
    };
    assert_json_exit(&run("first"), 0);
    let report = assert_json_exit(&run("second"), 0);
    assert_reused(&report, &["whole", "files"]);
    project.assert_nothing_left();
}

/// A step of a `parts` target above the command can read the connection settings around the run,
/// so a change to them alone reruns the command and its step.
#[test]
fn a_connection_a_parent_step_reads_stays_in_the_key() {
    a_parent_step_reads_the_connection(false);
}

/// The child's own `PGSERVICE` hides the inherited one from the child, but not from the step.
#[test]
fn a_connection_a_parent_step_reads_under_the_child_s_own_stays_in_the_key() {
    a_parent_step_reads_the_connection(true);
}

/// `masked`: the child `whole` sets a `PGSERVICE` of its own.
fn a_parent_step_reads_the_connection(masked: bool) {
    let project = Project::new();
    commands(&project);
    if masked {
        project.configure("{ OWN = \"own\"", "{ PGSERVICE = \"fixed\", OWN = \"own\"");
    }
    let suite = "[target.suite]\nboundary = 'fixture'\nrunner = 'parts'\nparts = ['whole']\n\
        needs = ['check']\n[step.check]\ncommand = ['sh', '-c', 'test \"$PGSERVICE\" = first']\n\n[cache]";
    project.configure("[cache]", suite);
    let whole = "[target.whole]\nboundary = 'fixture'\n";
    project.configure(whole, &format!("{whole}selection = 'opt-in'\n"));
    commit(
        dir_of(&project),
        "a parts target whose step reads the service",
    );
    let run = |service: &str| {
        let mut command = project.command(&["run", "suite", "--json"]);
        command.env("PGSERVICE", service).output().unwrap()
    };
    assert_json_exit(&run("first"), 0);
    let out = run("second");
    assert_ne!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    project.assert_nothing_left();
}

#[test]
fn a_command_that_prints_its_copy_shows_no_password() {
    let project = Project::new();
    let prints = "printf '%s' \"$PGPASSWORD\" > \"$SEEN/password\"\n\
        echo \"password $PGPASSWORD url $DATABASE_URL app $APP_URL\"\n\
        printf 'split %s' \"$(printf '%s' \"$PGPASSWORD\" | cut -c1-9)\" >&2\n\
        printf '%s end\\n' \"$(printf '%s' \"$PGPASSWORD\" | cut -c10-)\" >&2\n\
        exit 1\n";
    project.write("prints.sh", prints);
    let target = "[target.prints]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        command = [\"sh\", \"prints.sh\"]\n\n[cache]";
    project.configure("[cache]", target);
    commit(dir_of(&project), "a command that prints its copy");
    let out = project
        .command(&["run", "prints", "--json"])
        .output()
        .unwrap();
    assert_no_password(&project, &out);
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

/// A copy whose drop failed once is dropped again at once, so the next file finds room on a
/// server with room for one copy, and the failure still keeps the target from a pass.
#[test]
fn a_drop_that_fails_once_strands_no_room() {
    let project = Project::new();
    let once = "test -e \"$SEEN/tried\" || { touch \"$SEEN/tried\"; exit 4; }\n";
    project.write("drop.sh", once);
    project.write("mark.sh", "touch \"$SEEN/ran-$(basename \"$1\")\"\n");
    for file in ["cases/one.txt", "cases/two.txt"] {
        project.write(file, "");
    }
    room_for_one(
        &project,
        "before-drop = { command = [\"sh\", \"drop.sh\"] }",
    );
    let target = "[target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        threads = 1\ntimeout = \"30s\"\n\
        per-file = { files = [\"cases/*.txt\"], command = [\"sh\", \"mark.sh\", \"{file}\"] }\n\n\
        [cache]";
    project.configure("[cache]", target);
    commit(
        dir_of(&project),
        "a drop that fails once on a server with room for one copy",
    );
    for flags in [&["--json"][..], &["--json", "--no-fail-fast"]] {
        let _ = std::fs::remove_file(project.seen.join("tried"));
        let out = project
            .command(&[&["run", "files"][..], flags].concat())
            .output()
            .unwrap();
        let report = assert_json_exit(&out, 3);
        assert!(report.to_string().contains("before-drop"), "{report}");
        for file in ["one.txt", "two.txt"] {
            let ran = project.seen.join(format!("ran-{file}"));
            assert!(ran.exists(), "{flags:?}: {file} ran: {report}");
            std::fs::remove_file(ran).unwrap();
        }
        project.assert_nothing_left();
    }
    // A copy that cannot be dropped again either leaves the later files no wait for room.
    project.write("drop.sh", "exit 4\n");
    let out = project
        .command(&["run", "files", "--json"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, 3);
    assert!(
        report.to_string().contains("gives no more copies"),
        "{report}"
    );
}

/// A case whose output only reads like a refused connection, such as a test named for one or a
/// line it prints, is a plain failure: only the server's own refusal of the case's copy is one.
#[test]
fn a_case_that_only_prints_a_refusal_is_a_plain_failure() {
    let project = Project::new();
    let printed = "echo 'test rejects_too_many_connections ... FAILED'\n\
        echo 'FATAL: zu viele Verbindungen für Rolle (SQLSTATE 53300)' >&2\nexit 1\n";
    project.write("refused.sh", printed);
    project.write("cases/one.txt", "");
    let target = "[target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        per-file = { files = [\"cases/*.txt\"], command = [\"sh\", \"refused.sh\", \"{file}\"] }\n\n\
        [cache]";
    project.configure("[cache]", target);
    commit(dir_of(&project), "a per-file case prints a refusal");
    let out = project
        .command(&["run", "files", "--json"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, 1);
    assert!(!report.to_string().contains("FG7022"), "{report}");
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
/// and passed, is not the case's: a case that then fails on its own stays a plain failure.
#[test]
fn a_refusal_outside_the_launch_leaves_a_plain_failure() {
    let project = Project::new();
    commands(&project);
    let failing = format!("{CASE}echo 'an assertion failed' >&2\nexit 1\n");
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

/// A per-file target on the database whose files run `threads` at a time.
fn files_at_once(project: &Project, threads: u32) {
    project.write("mark.sh", "touch \"$SEEN/ran-$(basename \"$1\")\"\n");
    for file in ["cases/one.txt", "cases/two.txt"] {
        project.write(file, "");
    }
    let target = format!(
        "[target.files]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
         threads = {threads}\ntimeout = \"30s\"\n\
         per-file = {{ files = [\"cases/*.txt\"], command = [\"sh\", \"mark.sh\", \"{{file}}\"] }}\n\n\
         [cache]"
    );
    project.configure("[cache]", &target);
}

/// A Rust case's copy whose drop fails once is dropped again at once, so the next case finds room
/// on a server with room for one copy.
#[test]
fn a_rust_case_whose_drop_fails_once_strands_no_room() {
    let project = Project::new();
    let once = "test -e \"$SEEN/tried\" || { touch \"$SEEN/tried\"; exit 4; }\n";
    project.write("drop.sh", once);
    room_for_one(
        &project,
        "before-drop = { command = [\"sh\", \"drop.sh\"] }",
    );
    project.configure("budget = \"30s\"", "budget = \"30s\"\ntimeout = \"40s\"");
    commit(
        dir_of(&project),
        "a Rust drop that fails once on a small server",
    );
    let out = project
        .command(&["run", "db", "--json", "--no-fail-fast"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, 3);
    assert!(report.to_string().contains("before-drop"), "{report}");
    for case in ["a", "b"] {
        assert!(project.seen.join(case).exists(), "{case} ran: {report}");
    }
    project.assert_nothing_left();
}

/// A copy that cannot be dropped, or whose failed setup cannot be cleaned up, strands its room, so
/// a launch already waiting for room stops at once, and a later one never waits.
#[test]
fn a_stranded_copy_stops_every_launch_that_waits_for_room() {
    for (threads, hooks) in [
        (
            2,
            "before-drop = { command = [\"sh\", \"-c\", \"exit 4\"] }",
        ),
        (
            1,
            "after-copy = { command = [\"sh\", \"-c\", \"exit 5\"] }\n\
             before-drop = { command = [\"sh\", \"-c\", \"exit 4\"] }",
        ),
    ] {
        let project = Project::new();
        room_for_one(&project, hooks);
        files_at_once(&project, threads);
        commit(dir_of(&project), "a copy that is never dropped");
        let out = project
            .command(&["run", "files", "--json", "--no-fail-fast"])
            .output()
            .unwrap();
        let report = assert_json_exit(&out, 3);
        assert!(
            report.to_string().contains("gives no more copies"),
            "{threads}: {report}"
        );
    }
}

/// A prepared transaction that a launch leaves in its copy, which no forced drop can end, is
/// rolled back before the copy is dropped, and only that copy's own.
#[test]
fn a_prepared_transaction_left_in_a_copy_is_rolled_back_before_its_drop() {
    let project = Project::new();
    commands(&project);
    let env = "env = { APP_URL = \"{url}\" }";
    project.configure(
        env,
        &format!("settings = [\"max_prepared_transactions=2\"]\n{env}"),
    );
    commit(dir_of(&project), "a server with two-phase commit");
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let mut command = project.command(&["run", "whole"]);
    let mut starter = Starter::spawn(&mut command, dir_of(&project));
    starter.wait_for(&project.seen.join("whole"), "the launch to run");
    let url = &saw(&project, "whole")[0];
    let schema = url.rsplit("%3D").next().unwrap();
    let prepare =
        format!("BEGIN; CREATE TABLE {schema}.left_open (); PREPARE TRANSACTION 'fg_left_open'");
    connect(url).execute(&prepare).unwrap();
    std::fs::remove_file(project.seen.join("hold")).unwrap();
    let out = starter.finish();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    project.assert_nothing_left();
}

/// SQL that the server's own superuser runs in `database`, inside the shard's container.
fn superuser(container: &str, database: &str, sql: &str) -> String {
    let out = std::process::Command::new("docker")
        .env("DOCKER_HOST", super::docker_host())
        .args(["exec", container, "psql", "-U", "fastgate", "-d", database])
        .args(["-v", "ON_ERROR_STOP=1", "-tAc", sql])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{sql}: {said}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A prepared transaction that holds a row the before-drop hook changes is rolled back before the
/// hook runs, so the hook never waits on its locks, and a prepared transaction of another database
/// on the same server is left as it is.
#[test]
fn a_hook_never_waits_on_what_a_prepared_transaction_holds() {
    let project = Project::new();
    commands(&project);
    let hook = "url=${DATABASE_URL%%\\?*}; schema=${DATABASE_URL##*%3D}\n\
        c=$(docker ps --format '{{.ID}} {{.Ports}}' | grep \":$PGPORT->\" | cut -d' ' -f1)\n\
        timeout 20 docker exec \"$c\" psql -U fastgate -d \"${url##*/}\" -v ON_ERROR_STOP=1 \\\n\
          -c \"UPDATE $schema.seeded SET n = 2\" > \"$SEEN/hook\" 2>&1\n";
    project.write("drop.sh", hook);
    let env = "env = { APP_URL = \"{url}\" }";
    let settings = "settings = [\"max_prepared_transactions=2\"]";
    let drop = "before-drop = { command = [\"sh\", \"drop.sh\"] }";
    project.configure(env, &format!("{settings}\n{drop}\n{env}"));
    commit(
        dir_of(&project),
        "a hook that changes a row a transaction holds",
    );
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let mut command = project.command(&["run", "whole", "--json"]);
    let mut starter = Starter::spawn(&mut command, dir_of(&project));
    starter.wait_for(&project.seen.join("whole"), "the launch to run");
    let url = &saw(&project, "whole")[0];
    let schema = url.rsplit("%3D").next().unwrap();
    let mut copy = connect(url);
    copy.execute(&format!(
        "CREATE TABLE {schema}.seeded (n int); INSERT INTO {schema}.seeded VALUES (1)"
    ))
    .unwrap();
    let held =
        format!("BEGIN; UPDATE {schema}.seeded SET n = 3; PREPARE TRANSACTION 'fg_holds_row'");
    copy.execute(&held).unwrap();
    let status = project.status();
    let container = status["db"]["servers"][0]["shards"][0]["container"]
        .as_str()
        .unwrap();
    let unrelated = "BEGIN; CREATE TABLE unrelated (); PREPARE TRANSACTION 'fg_unrelated'";
    superuser(container, "postgres", unrelated);
    std::fs::remove_file(project.seen.join("hold")).unwrap();
    let started = std::time::Instant::now();
    let out = starter.finish();
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{report}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(15),
        "{report}"
    );
    let kept = "SELECT gid FROM pg_prepared_xacts";
    assert_eq!(superuser(container, "postgres", kept), "fg_unrelated");
    superuser(container, "postgres", "ROLLBACK PREPARED 'fg_unrelated'");
    project.assert_nothing_left();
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
