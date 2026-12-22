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

/// A file that a command names through `{memory}` counts, with no `identity` in the resource. The
/// resource leaves it out of `inputs`, so only the command names it.
#[test]
fn an_operand_with_the_memory_in_its_name_is_part_of_the_pass() {
    fixture(|p, _, env| {
        let named = p.dir.path().join("start-1048576.sh");
        fs::rename(p.dir.path().join("start.sh"), &named).unwrap();
        change(p, |s| {
            let s = s.replace("start.sh, stop.sh", "stop.sh");
            let s = s.replace("[sh, start.sh]", "[sh, 'start-{memory}.sh']");
            format!("memory: 1MiB\n{s}")
        });
        let status = |doc: &Value| doc["targets"][0]["cache"]["state"].clone();
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        let (doc, _) = p.json(RUN, env);
        assert_eq!(status(&doc), "reused", "{doc}");
        let text = fs::read_to_string(&named).unwrap();
        fs::write(&named, format!("{text}\n# change\n")).unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(status(&doc), "fresh", "{doc}");
        let (check, _) = p.json(&["check", "--json"], env);
        let said = check["diagnostics"].to_string();
        assert!(said.contains("FG2062"), "{said}");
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
fn identical_direct_script_restores_the_cleanup_authority() {
    use std::os::unix::fs::PermissionsExt;
    fixture(|p, path, env| {
        let script = p.dir.path().join("stop.sh");
        let original = format!("#!/bin/sh\n{}", fs::read_to_string(&script).unwrap());
        fs::write(&script, &original).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        change(p, |s| s.replace("[sh, stop.sh]", "[./stop.sh]"));
        fs::write(path.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success() && path.join("owner").exists());
        fs::remove_file(path.join("blocked")).unwrap();
        fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        assert!(!p.run(GC, env).status.success());
        fs::write(&script, original).unwrap();
        let (gc, out) = p.json(GC, env);
        assert!(out.status.success() && !path.join("owner").exists(), "{gc}");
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
fn unreproducible_absolute_checkout_shebang_stops_before_create() {
    use std::os::unix::fs::PermissionsExt;
    fixture(|p, path, env| {
        let script = p.dir.path().join("retire");
        let runner = p.dir.path().join("interpreter");
        fs::write(&script, format!("#!{}\n", runner.display())).unwrap();
        fs::write(&runner, "#!/bin/sh\nexit 0\n").unwrap();
        for name in [script, runner] {
            fs::set_permissions(name, fs::Permissions::from_mode(0o700)).unwrap();
        }
        change(p, |s| s.replace("[sh, stop.sh]", "[./retire]"));
        assert!(!p.run(RUN, env).status.success() && !path.join("owner").exists());
    });
}

#[test]
fn missing_or_shell_wrapped_absolute_scripts_are_rejected_before_create() {
    for shell in [true, false] {
        fixture(|p, path, env| {
            let file = path.join("outside.sh");
            let cmd = if shell {
                fs::write(&file, "exit 0").unwrap();
                format!("[sh, -c, 'exec sh {}']", file.display())
            } else {
                format!("[sh, '{}']", file.display())
            };
            change(p, |s| s.replace("[sh, stop.sh]", &cmd));
            assert!(!p.run(RUN, env).status.success() && !path.join("owner").exists());
        });
    }
}

#[test]
fn escaped_braces_in_stop_name_invalidate_a_warm_pass() {
    fixture(|p, _, env| {
        let file = p.dir.path().join("stop-{blue}.sh");
        fs::rename(p.dir.path().join("stop.sh"), &file).unwrap();
        change(p, |s| {
            s.replace("start.sh, stop.sh", "start.sh")
                .replace("[sh, stop.sh]", "[sh, 'stop-{{blue}}.sh']")
        });
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        common::assert_reused(&p.json(RUN, env).0, &["leaf"]);
        fs::write(&file, "exit 1").unwrap();
        assert!(!p.run(RUN, env).status.success());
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
fn absolute_shell_operands_and_equals_in_outside_filenames_are_refused_before_start() {
    for shell in [false, true] {
        fixture(|p, path, env| {
            let file = path.join("stop=blue.sh");
            fs::write(&file, "exit 0").unwrap();
            let cmd = if shell {
                format!("[sh, -c, 'exec sh {}/stop.sh']", p.dir.path().display())
            } else {
                format!("[sh, '{}']", file.display())
            };
            change(p, |s| s.replace("[sh, stop.sh]", &cmd));
            let (doc, out) = p.json(RUN, env);
            assert!(
                !out.status.success() && !path.join("events").exists(),
                "{doc}"
            );
        });
    }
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
fn escaped_shell_operands_are_part_of_the_pass() {
    fixture(|p, _, env| {
        let file = p.dir.path().join("seed-{blue}.sh");
        fs::write(&file, "exit 0").unwrap();
        change(p, |s| {
            s.replace(
                "start:\n",
                "start:\n  - run: [sh, -c, 'sh \"seed-{{blue}}.sh\"']\n",
            )
        });
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        common::assert_reused(&p.json(RUN, env).0, &["leaf"]);
        fs::write(file, "exit 1").unwrap();
        assert!(!p.run(RUN, env).status.success());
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
    for cmd in [
        "[env, '{dir}/retire']",
        "[env, 'unresolved-cleanup-tool']",
        "[python3, -W, error, '{dir}/stop.py']",
        "[python3, -X, dev, '{dir}/stop.py']",
        "[sh, '{dir}/stop.sh']",
        "[python3, '-B', '{dir}/stop.py']",
        "[python3, '-O', '{dir}/stop.py']",
        "[sh, -c, 'exec sh \"$FASTGATE_DIR/stop.sh\"']",
    ] {
        fixture(|p, path, env| {
            change(p, |s| s.replace("[sh, stop.sh]", cmd));
            let (doc, out) = p.json(RUN, env);
            assert!(
                !out.status.success() && !path.join("events").exists(),
                "{doc}"
            );
        });
    }
}

#[test]
fn a_computed_shell_program_cannot_run_from_private_state() {
    fixture(|p, path, env| {
        change(p, |s| {
            s.replace(
                "[sh, stop.sh]",
                r#"[sh, -c, 'exec "$FASTGATE_DIR/stop.sh"']"#,
            )
        });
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
    for option in ["-W, error", "-X, dev"] {
        fixture(|p, path, env| {
            fs::write(p.dir.path().join("stop.py"), "import os,sys\nassert sys.argv[1]==os.environ['FASTGATE_DIR']\nos.execv('/bin/sh',['sh','stop.sh'])\n").unwrap();
            change(p, |s| {
                s.replace(
                    "[sh, stop.sh]",
                    &format!("[env, python3, {option}, stop.py, '{{dir}}']"),
                )
            });
            let (doc, out) = p.json(RUN, env);
            assert!(
                out.status.success() && !path.join("owner").exists(),
                "{doc}"
            );
        });
    }
}

#[test]
fn inline_cleanup_cannot_change_the_verified_working_directory_or_tool_search() {
    for body in [
        r#"cd "$FASTGATE_DIR" && exec sh stop.sh"#,
        r#"PATH="$FASTGATE_DIR:$PATH" exec sh stop.sh"#,
        r#"exec sh -c "cd \"$FASTGATE_DIR\" && sh stop.sh""#,
    ] {
        fixture(|p, path, env| {
            change(p, |s| {
                s.replace("[sh, stop.sh]", &format!("[sh, -c, '{body}']"))
            });
            let (doc, out) = p.json(RUN, env);
            assert!(
                !out.status.success() && !path.join("events").exists(),
                "{body}: {doc}"
            );
        });
    }
}

fn path_cleanup(command: &str, deleted: bool) {
    use std::os::unix::fs::PermissionsExt;
    fixture(|p, path, env| {
        let bin = p.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let tool = bin.join("retire-tool");
        fs::write(&tool, "#!/bin/sh\nexec sh stop.sh\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        change(p, |s| {
            s.replace(
                "[sh, stop.sh]\n    env:",
                &format!("{command}\n    env:\n      PATH: 'bin:/usr/bin:/bin'"),
            )
        });
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !path.join("owner").exists(),
            "{doc}"
        );
        common::assert_reused(&p.json(RUN, env).0, &["leaf"]);
        if deleted {
            fs::remove_file(&tool).unwrap();
            let (doc, out) = p.json(RUN, env);
            assert!(
                !out.status.success() && !path.join("owner").exists(),
                "{doc}"
            );
            assert_eq!(
                fs::read_to_string(path.join("events")).unwrap(),
                "start\ntest\nstop\n"
            );
            return;
        }
        fs::write(&tool, "#!/bin/sh\nexit 9\n").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && path.join("owner").exists(),
            "{doc}"
        );
    });
}

#[test]
fn wrapped_path_executable_invalidates_a_warm_pass() {
    path_cleanup("[env, retire-tool]", false);
}

#[test]
fn inline_path_executable_is_copied_and_invalidates_a_warm_pass() {
    path_cleanup("[sh, -c, 'retire-tool']", false);
}

#[test]
fn a_missing_inline_stop_tool_prevents_a_second_start() {
    path_cleanup("[sh, -c, 'set -eu && : && retire-tool']", true);
}
