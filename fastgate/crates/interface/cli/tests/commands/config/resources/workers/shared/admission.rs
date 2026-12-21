use super::*;

pub(super) fn target(p: &Project, map: impl FnOnce(String) -> String) {
    let file = p.dir.path().join(".fastgate/boundaries/api.toml");
    fs::write(&file, map(fs::read_to_string(&file).unwrap())).unwrap();
    common::commit(p.dir.path(), "admission");
}

#[test]
fn filtered_worker_never_requests_its_service() {
    service(|p, root, env| {
        target(p, |s| {
            s.replace("[target.a]", "[target.a]\nresources=[]")
                .replace("command=['sh','client.sh']", "command=['true']")
        });
        let home = p.home.path().join(".fastgate");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("fastgate.toml"),
            "[resources]\ncontainer-memory='1024GiB'",
        )
        .unwrap();
        let (doc, out) = p.json(&["run", "a", "b", "--filter", "a", "--json"], env);
        assert!(
            out.status.success()
                && doc["targets"][0]["status"] == "passed"
                && !root.join("starts").exists(),
            "{doc}"
        );
    });
}

#[test]
fn common_step_failure_keeps_the_service_cold() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join("fastgate.toml"),
            "[step.generate]\ncommand=['false']\ninputs=[]\n",
        )
        .unwrap();
        target(p, |s| s.replace("runner=", "needs=['generate']\nrunner="));
        let (doc, out) = p.json(BOTH, env);
        assert!(
            !out.status.success()
                && !root.join("starts").exists()
                && doc.to_string().contains("generate"),
            "{doc}"
        );
    });
}

#[test]
fn worker_local_step_produces_an_input_before_service_start() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join("fastgate.toml"),
            "[step.generate]\ncommand=['cp','original','boot.sh']\ninputs=['original']\n",
        )
        .unwrap();
        fs::rename(p.dir.path().join("boot.sh"), p.dir.path().join("original")).unwrap();
        target(p, |s| {
            s.replace("[target.a]", "[target.a]\nneeds=['generate']")
                .replace("[target.b]", "[target.b]\nresources=[]")
                .replace("command=['sh','client.sh']", "command=['true']")
        });
        let (doc, out) = p.json(BOTH, env);
        assert!(
            out.status.success() && root.join("starts").exists(),
            "{doc}"
        );
    });
}

#[test]
fn unkeyable_or_absent_probe_uses_only_a_run_local_generation() {
    for recipe in [
        PRIVATE
            .replace("  run: [printf, 'version-1']", "  run: [missing-probe]")
            .replace("{identity}", "version-1"),
        format!(
            "cache: never\n{}",
            PRIVATE.replace("test \"$VERSION\"", "cd . && test \"$VERSION\"")
        ),
    ] {
        with_fixture(&format!("share: run\n{recipe}"), |p, log, env| {
            for _ in 0..2 {
                let (doc, out) = p.json(BOTH, env);
                assert!(out.status.success(), "{doc}");
            }
            let rows = fs::read_to_string(log).unwrap();
            let paths: Vec<_> = rows.lines().collect();
            assert_eq!(paths.len(), 4);
            assert_eq!(paths[0], paths[1]);
            assert_ne!(paths[0], paths[2]);
        });
    }
}

#[test]
fn unrelated_startup_does_not_charge_the_other_service() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join(".fastgate/resources/other.yaml"),
            format!("share: run\n{PRIVATE}"),
        )
        .unwrap();
        let script = p.dir.path().join("boot.sh");
        let mut body = fs::read_to_string(&script).unwrap();
        body.push_str("python3 -c 'import threading; threading.Event().wait(6)'\n");
        fs::write(script, body).unwrap();
        target(p, |s| {
            s.replace(
                "[target.b]",
                "[target.b]\nresources=['other']\ntimeout='4s'",
            )
            .replace("command=['sh','client.sh']", "command=['true']")
        });
        let (doc, out) = p.json(BOTH, env);
        assert!(
            out.status.success() && root.join("stops").exists(),
            "{} {doc}",
            doc["diagnostics"]
        );
    });
}

#[test]
fn serial_service_loss_stops_live_client() {
    with_fixture(&format!("share: run\n{SERVER}"), |p, log, env| {
        fs::write(
            p.dir.path().join("client.sh"),
            r#"set -eu
echo "$SERVICE_PID" >> "$LOG"
kill -TERM "$SERVICE_PID"
python3 -c 'import threading; threading.Event().wait(2)'
echo survived >> "$LOG"
"#,
        )
        .unwrap();
        common::commit(p.dir.path(), "hold a serial borrower");
        let (doc, out) = p.json(
            &["run", "a", "b", "--write-cap", "1073741824", "--json"],
            env,
        );
        let rows = fs::read_to_string(log).unwrap();
        assert!(!out.status.success() && !rows.contains("survived"), "{doc}");
    });
}

#[test]
fn ready_identity_must_still_match_for_a_serial_borrower() {
    let recipe = PRIVATE
        .replace("  run: [printf, 'version-1']", "  run: [cat, source]")
        .replace("touch ", "echo changed > source && touch ");
    with_fixture(&format!("share: run\n{recipe}"), |p, log, env| {
        fs::write(p.dir.path().join("source"), "version-1").unwrap();
        common::commit(p.dir.path(), "probe changes during start");
        let (doc, out) = p.json(
            &["run", "a", "b", "--json", "--write-cap", "1073741824"],
            env,
        );
        assert!(!out.status.success() && !log.exists(), "{doc}");
    });
}

#[test]
fn a_failed_second_request_unwinds_the_first() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join(".fastgate/resources/failing.yaml"),
            "share: run\ninputs: []\nstart:\n  - run: ['false']\nstop: []\n",
        )
        .unwrap();
        target(p, |s| s.replace("['web']", "['web','failing']"));
        let (doc, out) = p.json(BOTH, env);
        assert!(
            !out.status.success() && !root.join("uses").exists(),
            "{doc}"
        );
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(fs::read_to_string(root.join("stops")).unwrap(), starts);
    });
}

#[test]
fn missing_probe_keeps_evidence_for_a_path_tool() {
    path_edit("[serve]", "serve");
}

#[test]
fn missing_shell_fallback_does_not_hide_a_resolved_tool() {
    path_edit("[sh, -c, 'serve || missing-fallback']", "serve");
}

#[test]
fn rejected_wrapper_preserves_its_own_tool() {
    path_edit("[uv, run, serve]", "uv");
}

#[test]
fn nested_shell_preserves_outer_tools() {
    path_edit("[sh, -c, 'serve || sh -c missing-fallback']", "serve");
}

#[test]
fn nested_shell_keeps_the_executable_inside_it() {
    path_edit("[sh, -c, 'sh -c serve']", "serve");
}

#[test]
fn environment_wrapper_keeps_the_selected_program() {
    path_edit("[env, MODE=test, serve]", "serve");
}

#[test]
fn assignment_preserves_the_intermediate_wrapper() {
    path_edit("[env, MODE=test, uv, run, serve]", "uv");
}

#[test]
fn option_argument_does_not_hide_the_program() {
    path_edit("[env, -u, MODE, serve]", "serve");
}

#[test]
fn nested_wrapper_respects_the_changed_search_path() {
    path_edit("[env, PATH=alt:/usr/bin:/bin, uv, run, serve]", "alt/uv");
}

#[test]
fn inline_search_path_keeps_the_program_it_finds() {
    path_edit("[sh, -c, 'PATH=alt:/usr/bin:/bin serve']", "alt/serve");
}

#[test]
fn split_strings_and_directory_changes_keep_the_effective_program() {
    path_edit("[env, -S, serve]", "serve");
    path_edit("[env, '--split-string=MODE=test serve']", "serve");
    path_edit("[env, -C, alt, PATH=.:/usr/bin:/bin, serve]", "alt/serve");
    path_edit(
        "[env, --chdir=alt, PATH=.:/usr/bin:/bin, sh, -c, serve]",
        "alt/serve",
    );
    path_edit(
        "[sh, -c, 'cd alt && PATH=.:/usr/bin:/bin serve']",
        "alt/serve",
    );
}

fn path_edit(start: &str, tool: &str) {
    let (dir, tool) = tool.split_once('/').unwrap_or(("bin", tool));
    let recipe = r#"share: run
inputs: []
identity:
  run: [missing-probe]
start:
  - run: [serve]
    env:
      PATH: bin:/usr/bin:/bin
stop: []
"#;
    with_fixture(&recipe.replace("[serve]", start), |p, log, env| {
        let bin = p.dir.path().join(dir);
        fs::create_dir(&bin).unwrap();
        common::write_script(&bin.join(tool), "#!/bin/sh\nexit 0\n");
        fs::write(
            p.dir.path().join("client.sh"),
            format!("echo used >> \"$LOG\"\necho '# changed' >> {dir}/{tool}\n"),
        )
        .unwrap();
        common::commit(p.dir.path(), "mutable PATH tool");
        let (doc, out) = p.json(
            &["run", "a", "b", "--write-cap", "1073741824", "--json"],
            env,
        );
        assert!(
            !out.status.success()
                && doc.to_string().contains("generation changed")
                && fs::read_to_string(log).unwrap_or_default() == "used\n",
            "{doc}"
        );
    });
}
