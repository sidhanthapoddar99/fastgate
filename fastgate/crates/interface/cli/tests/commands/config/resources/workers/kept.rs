//! A service that stays after its run: who finds it again, who ends it, and with which programs.
use super::service::{copies, fixture};
use super::*;

const RUN: &[&str] = &["run", "api.own", "--no-cache", "--json"];

/// The kept service is found again by the program that the manager chose, and the same program ends
/// it later, from a folder where the manager would choose another one.
#[test]
fn a_service_behind_a_version_manager_is_kept_and_ended_by_the_same_version() {
    let manager = super::super::manager::Manager::new();
    fixture(|p, state, env| {
        let service = ".fastgate/resources/database.yaml";
        edit(p, service, "[sh, ", "[keep, ");
        edit(
            p,
            "service.sh",
            "say \"remove $DB_NAME\"",
            "say \"remove $DB_NAME by $KEPT\"",
        );
        let env = [env, &[("PATH", manager.search.as_str())]].concat();
        passed(p, RUN, &env);
        passed(p, RUN, &env);
        let started = said(state, "start");
        assert_eq!(started.len(), 1, "one service for both runs");
        passed(p, GC, &env);
        let name = started[0].split(' ').next().unwrap();
        assert_eq!(said(state, "remove"), [format!("{name} by 1")]);
    });
}

/// A kept service that no check uses is no run: an update goes on, and the installed version ends
/// the service later. Uninstall counts it apart from runs.
#[test]
fn a_kept_service_does_not_stop_an_update() {
    use crate::commands::update::{RELEASES, Releases, copied, later};
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let doc = passed(p, &["uninstall", "--dry-run", "--json"], env);
        assert_eq!(doc["uninstall"]["active_runs"], 0, "{doc:#}");
        assert_eq!(doc["uninstall"]["kept_services"], 1, "{doc:#}");

        let releases = Releases::with(&later(1));
        let (_bin, program) = copied();
        let from = releases.source();
        let out = common::fastgate_at(
            &program,
            (p.dir.path(), p.home.path()),
            &["update", "--json"],
            &[env, &[(RELEASES, from.as_str())]].concat(),
        );
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
        assert_eq!(doc["update"]["result"], "installed", "{doc:#}");
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// The homes of an account share one queue, but each keeps the services of its own runs. The others
/// name such a service with its project and its home, whose `gc` ends it.
#[test]
fn a_kept_service_of_another_home_is_named_with_its_home() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let home = fs::canonicalize(p.home.path().join(".fastgate")).unwrap();
        let other = p.home.path().join("other");
        let from_other = [env, &[("FASTGATE_HOME", other.to_str().unwrap())]].concat();
        named_from(p, &home, &from_other, true);
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        let away = p.home.path().join("away");
        fs::rename(&home, &away).unwrap();
        named_from(p, &home, &from_other, false);
        fs::rename(&away, &home).unwrap();

        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
        let doc = passed(p, GC, &from_other);
        assert_eq!(doc["elsewhere"], serde_json::json!([]), "{doc:#}");
    });
}

/// What a command from another home says of the service in `home`, which is there or `gone`.
fn named_from(p: &Project, home: &Path, env: Env, there: bool) {
    let home = home.to_str().unwrap();
    for command in ["status", "gc"] {
        let doc = passed(p, &["resources", command, "--json"], env);
        assert_eq!(doc["resources"], serde_json::json!([]), "{doc:#}");
        let [service] = &doc["elsewhere"].as_array().unwrap()[..] else {
            panic!("{doc:#}");
        };
        assert_eq!(service["name"], "database.fake", "{doc:#}");
        assert_eq!(service["memory"], 64 << 20, "{doc:#}");
        let worktree = Path::new(service["worktree"].as_str().unwrap());
        assert!(p.dir.path().ends_with(worktree.file_name().unwrap()));
        assert_eq!(service["home"], home, "{doc:#}");
        let text = common::stdout(&p.run(&["resources", command], env));
        let way = format!("run `fastgate resources gc` with FASTGATE_HOME={home}");
        let told = (text.contains(&way), text.contains("is gone"));
        assert_eq!(told, (there, !there), "{text}");
    }
    let doc = passed(p, &["uninstall", "--dry-run", "--json"], env);
    let count = i32::from(there);
    assert_eq!(doc["uninstall"]["kept_services"], count, "{doc:#}");
}

/// Its data is gone, so the run ends it and starts one new service. One that never gets ready is
/// started once and not again and again.
#[test]
fn a_kept_service_that_is_not_ready_is_replaced_once() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let name = said(state, "ready").remove(0);
        fs::remove_dir_all(state.join(&name)).unwrap();
        passed(p, RUN, env);
        assert_eq!(said(state, "start").len(), 2);
        assert_eq!(said(state, "remove"), [name]);

        let never = "    test ! -f \"$EVENTS/never\"\n    say \"ready";
        edit(p, "service.sh", "    say \"ready", never);
        let own = "resources: [database.fake: { refresh: true }]\n";
        let limited = format!("{own}    limit: 8s\n");
        edit(p, ".fastgate/boundaries/api.yaml", own, &limited);
        mark(state, "never");
        failed(p, RUN, env);
        assert_eq!(said(state, "start").len(), 3);
        assert_eq!(said(state, "test").len(), 2);
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 3);
    });
}

/// Editing the checkout's scripts after start still ends the kept service with the files it
/// started with.
#[test]
fn a_service_is_ended_only_with_the_files_that_it_started_with() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let script = p.dir.path().join("service.sh");
        let original = fs::read_to_string(&script).unwrap();
        let edited = original.replace("say \"remove", "say \"changed");
        common::write(p.dir.path(), "seed.txt", "later\n");
        common::write(p.dir.path(), "service.sh", &edited);
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
        assert_eq!(said(state, "changed"), Vec::<String>::new());
        assert_eq!((kept(p, env), copies(state).len()), (0, 0));
    });
}

/// A folder of the search path that a service must never see is left out for all its commands.
#[test]
fn a_forbidden_folder_of_the_search_path_reaches_no_command() {
    fixture(|p, state, env| {
        let looks = "set -eu\ncase $PATH in *forbidden-example*) exit 40 ;; esac\n";
        edit(p, "service.sh", "set -eu\n", looks);
        let search = "/nonexistent/forbidden-example/.cswap/bin:/usr/local/bin:/usr/bin:/bin";
        let env = [env, &[("PATH", search)]].concat();
        passed(p, RUN, &env);
        passed(p, RUN, &env);
        passed(p, GC, &env);
        assert_eq!(said(state, "start").len(), 1);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// The saved script still runs when the installed client moved to another folder on PATH.
/// Running the edited project script instead would use the wrong cleanup.
#[test]
fn gc_finds_a_moved_client_for_the_kept_cleanup() {
    fixture(|p, state, env| {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let search = format!(
            "{}:{}:/usr/local/bin:/usr/bin:/bin",
            old.path().display(),
            new.path().display()
        );
        let env = [env, &[("PATH", search.as_str())]].concat();
        let client = old.path().join("db-client");
        common::write_script(&client, "#!/bin/sh\nexec sh \"$@\"\n");
        edit(
            p,
            ".fastgate/resources/database.yaml",
            "[sh, service.sh, remove]",
            "[db-client, service.sh, remove]",
        );
        passed(p, RUN, &env);
        assert_eq!(said(state, "start").len(), 1);
        let aside = old.path().join("aside");
        fs::rename(client, &aside).unwrap();
        common::write(p.dir.path(), "service.sh", "exit 1\n");
        failed(p, GC, &env);
        assert_eq!(kept(p, &env), 1);
        fs::rename(aside, new.path().join("db-client")).unwrap();
        passed(p, GC, &env);
        assert_eq!(said(state, "remove").len(), 1);
        assert_eq!(kept(p, &env), 0);
    });
}
