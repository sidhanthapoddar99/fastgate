use super::*;

#[test]
fn expanded_cleanup_operand_is_pinned_for_pass_and_recovery() {
    fixture(|p, path, env| {
        let script = p.dir.path().join("stop-blue.sh");
        fs::rename(p.dir.path().join("stop.sh"), &script).unwrap();
        let original = fs::read(&script).unwrap();
        change(p, |s| {
            s.replace("start.sh, stop.sh", "start.sh")
                .replace("start:\n", "identity: {run: [printf, blue]}\nstart:\n")
                .replace("[sh, stop.sh]", "[sh, 'stop-{identity}.sh']")
        });
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        fs::write(&script, [original.clone(), b"\n# change".to_vec()].concat()).unwrap();
        fs::write(path.join("blocked"), "").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && path.join("owner").exists(),
            "{doc}"
        );
        fs::write(&script, r#"touch "$STORE/unauthorized""#).unwrap();
        assert!(!p.run(GC, env).status.success() && !path.join("unauthorized").exists());
    });
}

#[test]
fn an_external_cleanup_script_cannot_be_substituted() {
    fixture(|p, path, env| {
        let script = path.join("outside.sh");
        fs::write(&script, "exit 1").unwrap();
        change(p, |s| {
            s.replace("[sh, stop.sh]", &format!("[sh, '{}']", script.display()))
        });
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success(), "{doc}");
        fs::write(&script, r#"touch "$STORE/unauthorized""#).unwrap();
        let _ = p.run(GC, env);
        assert!(!path.join("unauthorized").exists() && !path.join("owner").exists());
    });
}

#[test]
fn changing_a_script_after_verification_never_executes_its_replacement() {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    fixture(|p, path, env| {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let barrier = format!(
            "import socket\ns=socket.create_connection(('127.0.0.1',{}),30)\nassert s.recv(1)\n",
            addr.port()
        );
        fs::write(p.dir.path().join("barrier.py"), barrier).unwrap();
        change(p, |s| {
            s.replace("start.sh, stop.sh", "start.sh, stop.sh, barrier.py")
                .replace(
                    "[sh, stop.sh]",
                    "[sh, -c, 'python3 barrier.py && exec sh stop.sh']",
                )
        });
        std::thread::scope(|scope| {
            let collect = scope.spawn(|| {
                let result = p.run(RUN, env);
                let _ = TcpStream::connect(addr);
                result
            });
            let (mut connection, _) = socket.accept().unwrap();
            fs::write(
                p.dir.path().join("stop.sh"),
                r#"touch "$STORE/unauthorized""#,
            )
            .unwrap();
            connection.write_all(b"x").unwrap();
            let result = collect.join().unwrap();
            assert!(
                !path.join("unauthorized").exists() && !path.join("owner").exists(),
                "{result:?}"
            );
        });
    });
}

#[test]
fn stop_preserves_an_endpoint_whose_name_starts_with_the_project_path() {
    fixture(|p, path, env| {
        let checkout = p.dir.path();
        let other = tempfile::Builder::new()
            .prefix(&format!(
                "{}-state-",
                checkout.file_name().unwrap().to_str().unwrap()
            ))
            .tempdir_in(checkout.parent().unwrap())
            .unwrap();
        change(p, |s| {
            s.replace(path.to_str().unwrap(), other.path().to_str().unwrap())
        });
        fs::write(p.dir.path().join("client.sh"), "exit 0").unwrap();
        common::commit(p.dir.path(), "sibling state");
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !other.path().join("owner").exists(),
            "{doc}"
        );
    });
}

#[test]
fn stop_copies_the_interpreter_chosen_by_env_instead_of_finding_a_decoy() {
    use std::os::unix::fs::PermissionsExt;
    fixture(|p, path, env| {
        let bin = p.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let write = |file: &Path, body: &str| {
            fs::write(file, body).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        };
        write(&path.join("retire-tool"), "#!/bin/sh\nexit 0\n");
        write(
            &bin.join("retire-tool"),
            "#!/bin/sh\nexec /bin/sh stop.sh\n",
        );
        write(&p.dir.path().join("retire"), "#!/usr/bin/env retire-tool\n");
        change(p, |s| {
            s.replace(
                "[sh, stop.sh]\n    env:",
                &format!(
                    "[./retire]\n    env:\n      PATH: 'bin:{}:/usr/bin:/bin'",
                    path.display()
                ),
            )
        });
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
    });
}

#[test]
fn successful_stop_is_recorded_before_local_snapshot_cleanup() {
    fixture(|p, path, env| {
        change(p, |s| {
            s.replace("[sh, stop.sh]",r#"[sh, -c, 'echo attempt >> "$STORE/attempts" && sh stop.sh && mv "$PWD" "$PWD.old"']"#)
        });
        let _ = p.run(RUN, env);
        assert!(p.run(GC, env).status.success());
        assert_eq!(
            fs::read_to_string(path.join("attempts")).unwrap(),
            "attempt\n"
        );
    });
}

#[test]
fn state_under_the_project_is_not_a_snapshot_operand() {
    fixture(|p, path, env| {
        let start = p.dir.path().join("start.sh");
        let text = fs::read_to_string(&start).unwrap();
        fs::write(
            start,
            format!("{text}\necho \"$FASTGATE_ID\" > \"$FASTGATE_DIR/handle\"\n"),
        )
        .unwrap();
        let stop = p.dir.path().join("stop.sh");
        let text = fs::read_to_string(&stop).unwrap();
        fs::write(
            stop,
            format!("test \"$1\" = \"--state=$FASTGATE_DIR\" && test \"$(cat \"$2\")\" = \"$FASTGATE_ID\" || exit 0\n{text}"),
        )
        .unwrap();
        change(p, |s| {
            s.replace(
                "[sh, stop.sh]",
                "[sh, stop.sh, '--state={dir}', '{dir}/handle']",
            )
        });
        let home = p.dir.path().join("state/private-home");
        let mut env = env.to_vec();
        env.push(("FASTGATE_HOME", home.to_str().unwrap()));
        let (doc, out) = p.json(&["run", "leaf", "--no-cache", "--json"], &env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
    });
}

#[test]
fn private_resource_receipts_are_outside_checkout_globs_but_real_matches_are_inputs() {
    fixture(|p, path, env| {
        let home = p.dir.path().join("state/private-home");
        let mut env = env.to_vec();
        env.push(("FASTGATE_HOME", home.to_str().unwrap()));
        let input = p.dir.path().join("stop.json");
        fs::write(&input, "first").unwrap();
        change(p, |s| {
            s.replace("start.sh, stop.sh", "start.sh, stop.sh, '**/stop.json'")
        });
        let (doc, out) = p.json(RUN, &env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
        let other = home.join("resources/other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("stop.json"), "unrelated").unwrap();
        common::assert_reused(&p.json(RUN, &env).0, &["leaf"]);
        fs::write(input, "second").unwrap();
        let (doc, out) = p.json(RUN, &env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\ntest\nstop\n".repeat(2)
        );
    });
}

#[test]
fn mutable_instance_data_cannot_supply_the_cleanup_script() {
    fixture(|p, path, env| {
        change(p, |s| s.replace("[sh, stop.sh]", "[sh, '{dir}/stop.sh']"));
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && !path.join("events").exists(),
            "{doc}"
        );
    });
}

#[test]
fn an_existing_private_file_is_not_a_checkout_script() {
    fixture(|p, path, env| {
        let home = p.dir.path().join("state/private-home");
        let mut env = env.to_vec();
        env.push(("FASTGATE_HOME", home.to_str().unwrap()));
        assert!(p.run(RUN, &env).status.success());
        let relative = "state/private-home/resources/other.sh";
        fs::write(p.dir.path().join(relative), "exit 0").unwrap();
        change(p, |s| {
            s.replace("[sh, stop.sh]", &format!("[sh, {relative}]"))
        });
        let (doc, out) = p.json(RUN, &env);
        assert!(
            !out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
    });
}

#[test]
fn verified_wrapper_and_python_option_values_keep_the_script_and_state_distinct() {
    fixture(|p, path, env| {
        fs::write(p.dir.path().join("stop.py"), "import os,sys\nassert sys.argv[1]==os.environ['FASTGATE_DIR']\nos.execv('/bin/sh',['sh','stop.sh'])\n").unwrap();
        change(p, |s| {
            s.replace(
                "[sh, stop.sh]",
                "[env, python3, -W, error, stop.py, '{dir}']",
            )
        });
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
    });
}

/// The programs that a stop finds on its `PATH`, behind a wrapper and in the text of a shell, are
/// copied with the project's files, and nothing starts while one of them is gone.
#[test]
fn a_stop_runs_its_copied_tools_and_a_missing_one_prevents_a_second_start() {
    use std::os::unix::fs::PermissionsExt;
    fixture(|p, path, env| {
        let bin = p.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        for (name, body) in [
            ("release-tool", "echo release >> \"$STORE/events\""),
            ("retire-tool", "exec sh stop.sh"),
        ] {
            let tool = bin.join(name);
            fs::write(&tool, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        }
        change(p, |s| {
            let (start, stop) = s.split_once("stop:\n").unwrap();
            let path = "    env:\n      PATH: 'bin:/usr/bin:/bin'\n";
            let step = |run: &str| {
                let step = stop.replace("[sh, stop.sh]", run);
                step.replace("    env:\n", path)
            };
            let wrapped = step("[env, release-tool]");
            let inline = step("[sh, -c, 'set -eu && : && retire-tool']");
            format!("{start}stop:\n{wrapped}{inline}")
        });
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
        common::assert_reused(&p.json(RUN, env).0, &["leaf"]);
        fs::remove_file(bin.join("retire-tool")).unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\ntest\nrelease\nstop\n"
        );
    });
}
