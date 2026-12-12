use super::*;

#[test]
fn queued_verdicts_keep_the_metered_tmpdir() {
    let f = Fixture::new();
    let ram = f.sample.runtime();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "test -d \"$TMPDIR\"\ntest -z \"${FG_TEMP_CONTROL+x}\"\nprintf '%s\\n' \"$TMPDIR\" > \"$git_dir/tmpdir\"\ntouch \"$TMPDIR/work\"\nprintf '%s\\n' \"$VARIANT\"",
        ),
    );
    let invoke = || {
        passed(
            f.command("one")
                .env("FASTGATE_TMPFS_DIR", &ram)
                .args(["run", "--cache", "--json", "t"])
                .output()
                .unwrap(),
        )
    };
    let metered = || {
        let path = fs::read_to_string(f.root().join(".git/tmpdir")).unwrap();
        let path = Path::new(path.trim());
        assert!(path.starts_with(&ram) && path.ends_with("data"), "{path:?}");
        assert!(!path.exists(), "{path:?} survived lease retirement");
        path.to_owned()
    };
    invoke();
    let first = metered();

    f.write(
        "fastgate.toml",
        &CONFIG.replace(
            "VARIANT = 'fixture'",
            "VARIANT = 'fixture', TMPDIR = '/tmp', FG_TEMP_CONTROL = 'override'",
        ),
    );
    let mut origin = invoke()["run_id"].clone();
    assert_ne!(metered(), first);
    for _ in 0..5 {
        let run = invoke();
        let cache = &run["targets"][0]["cache"];
        assert_eq!(cache["origin"], origin, "{run}");
        if cache["state"] == "reused" {
            return;
        }
        metered();
        origin = run["run_id"].clone();
    }
    panic!("the queued target never reused its pass");
}

#[test]
fn a_mixed_run_isolates_only_the_verdict_eligible_target() {
    let f = Fixture::new();
    f.write(
        "fastgate.toml",
        &format!(
            "{CONFIG}\n[target.ambient]\nrunner = 'command'\ncommand = ['./ambient']\njunit = true\n"
        ),
    );
    let print_environment = r#"printf '%s\n' "${HOME-unset}" "${USER-unset}" "${GOPATH-unset}" "${XDG_CONFIG_HOME-unset}" "${XDG_CACHE_HOME-unset}" "${XDG_DATA_HOME-unset}""#;
    let tally = "printf '%s\\n' \"$VARIANT\" >> \"$git_dir/executions\"";
    f.write(
        "reporter",
        &REPORTER.replace(
            tally,
            &format!("{print_environment} > \"$git_dir/eligible-env\"\n{tally}"),
        ),
    );
    f.write(
        "ambient",
        &REPORTER.replace(
            tally,
            &format!("{print_environment} > \"$git_dir/ambient-env\""),
        ),
    );
    fs::set_permissions(f.root().join("ambient"), fs::Permissions::from_mode(0o700)).unwrap();
    let invoke = |cached| {
        let mut cmd = f.command("one");
        cmd.envs([
            ("USER", "fixture-user"),
            ("GOPATH", "/fixture/go"),
            ("XDG_CONFIG_HOME", "/fixture/config"),
            ("XDG_CACHE_HOME", "/fixture/cache"),
            ("XDG_DATA_HOME", "/fixture/data"),
        ]);
        cmd.args(["run", "--json", "t", "ambient"]);
        if cached {
            cmd.arg("--cache");
        }
        crate::common::assert_json_exit(&cmd.output().unwrap(), 0)
    };
    let read = |name| fs::read_to_string(f.root().join(".git").join(name)).unwrap();
    invoke(false);
    let ambient = format!(
        "{}\nfixture-user\n/fixture/go\n/fixture/config\n/fixture/cache\n/fixture/data\n",
        f.sample.home.path().display()
    );
    assert_eq!(read("ambient-env"), ambient);
    assert_eq!(read("eligible-env"), ambient);

    for _ in 0..6 {
        f.write(".git/ambient-env", "awaiting the next launch");
        let doc = invoke(true);
        assert_eq!(read("ambient-env"), ambient);
        assert_eq!(read("eligible-env"), "unset\n".repeat(6));
        let mut reused = false;
        for target in doc["targets"].as_array().unwrap() {
            if target.get("reused").is_some() {
                assert_eq!(target["name"], "t", "{doc}");
                reused = true;
            }
        }
        if reused {
            return;
        }
    }
    panic!("the eligible target never reused its pass");
}

#[test]
fn a_private_search_directory_is_hidden_and_keeps_a_verified_pass() {
    let mut f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace(
            "git_dir=",
            "case :$PATH: in *'/.cswap/'*) exit 85;; esac\ngit_dir=",
        ),
    );
    f.prime();
    let public = f.assert_reused();
    let shims = f.root().join(".git/.cswap/shims");
    fs::create_dir_all(&shims).unwrap();
    f.search =
        std::env::join_paths(std::iter::once(shims).chain(std::env::split_paths(FIXTURE_PATH)))
            .unwrap();
    let report = f.run("one");
    let cache = &report["targets"][0]["cache"];
    assert_eq!(
        cache["origin"], public["targets"][0]["reused"]["origin"],
        "{report}"
    );
    f.assert_reused();

    // Force a fresh launch so the reporter checks the actual child PATH.
    f.run("two");
}

#[test]
fn an_executable_only_in_a_private_search_directory_cannot_pass() {
    let mut f = Fixture::new();
    f.write("fastgate.toml", &CONFIG.replace("./reporter", "reporter"));
    let shims = f.root().join(".git/.cswap/shims");
    fs::create_dir_all(&shims).unwrap();
    let original = f.root().join("reporter");
    f.search = std::env::join_paths(
        std::iter::once(shims.clone())
            .chain(std::iter::once(f.root().to_owned()))
            .chain(std::env::split_paths(FIXTURE_PATH)),
    )
    .unwrap();
    f.prime();
    fs::rename(original, shims.join("reporter")).unwrap();
    let before = f.count();
    let out = f.invoke(&["run", "--cache", "--json", "t"], "one");
    assert_ne!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(f.count(), before);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(doc["targets"][0].get("reused").is_none(), "{doc}");
}

#[test]
fn why_and_run_receipts_keep_the_executable_refusal() {
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace("#!/bin/sh", "#!/usr/bin/env sh"),
    );
    let run = f.run("one");
    let run_id = run["run_id"].as_str().unwrap();
    let reason = "the script interpreter could not be verified";
    assert_eq!(run["targets"][0]["cache"]["why"], reason, "{run}");
    for args in [
        &["why", "t", "--json"][..],
        &["why", "t", "--json", "--run", run_id],
    ] {
        let out = f.invoke(args, "one");
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        let why: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(why["explanation"]["cache"]["why"], reason, "{why}");
    }
}

#[test]
fn inherited_terminal_values_are_hidden_and_share_a_verdict() {
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "printf '%s\\n' \"${FG_FIXTURE_SESSION-unset}\" > \"$git_dir/session\"\nprintf '%s\\n' \"$VARIANT\"",
        ),
    );
    let invoke = |session, cache| {
        let mut command = f.command("one");
        command.args(["run", "--json", "t"]);
        if cache {
            command.arg("--cache");
        }
        passed(
            command
                .envs([
                    ("HC_TERMINAL_ID", session),
                    ("OLDPWD", session),
                    ("SHLVL", session),
                    ("FG_FIXTURE_SESSION", session),
                ])
                .output()
                .unwrap(),
        )
    };
    let session = || fs::read_to_string(f.root().join(".git/session")).unwrap();
    invoke("first", false);
    assert_eq!(session(), "first\n");
    let mut origin = invoke("first", true)["run_id"].clone();
    assert_eq!(session(), "unset\n");

    for _ in 0..5 {
        let before = f.count();
        let run = invoke("second", true);
        let cache = &run["targets"][0]["cache"];
        assert_eq!(cache["origin"], origin, "{run}");
        if f.count() == before {
            assert_eq!(cache["state"], "reused", "{run}");
            return;
        }
        assert_eq!(session(), "unset\n");
        origin = run["run_id"].clone();
    }
    panic!("a different terminal never reused the original pass");
}

#[test]
fn a_changed_inherited_carried_variable_runs_fresh_and_fixed_locale_reuses() {
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "printf '%s|%s|%s\\n' \"${LANG-unset}\" \"${LC_ALL-unset}\" \"${JAVA_HOME-unset}\" > \"$git_dir/locale\"\nprintf '%s\\n' \"$VARIANT\"",
        ),
    );
    f.prime();
    assert_eq!(
        fs::read_to_string(f.root().join(".git/locale")).unwrap(),
        "unset|C.UTF-8|/fixture/jdk-1\n"
    );

    // Changing inherited LANG/LC_ALL keeps the fixed C.UTF-8 locale and reuses the pass.
    let mut reused = false;
    for _ in 0..5 {
        let before = f.count();
        let report = passed(
            f.command("one")
                .env("LANG", "fr_FR.UTF-8")
                .env("LC_ALL", "fr_FR.UTF-8")
                .args(["run", "--cache", "--json", "t"])
                .output()
                .unwrap(),
        );
        if f.count() == before {
            assert_eq!(report["targets"][0]["cache"]["state"], "reused", "{report}");
            reused = true;
            break;
        }
    }
    assert!(reused, "inherited locale change prevented reuse");

    // Changing a carried variable outside the noise list misses and names it.
    let before = f.count();
    let report = f.run("two");
    assert_eq!(f.count(), before + 1);
    assert_eq!(
        fs::read_to_string(f.root().join(".git/locale")).unwrap(),
        "unset|C.UTF-8|/fixture/jdk-2\n"
    );
    assert_eq!(
        report["targets"][0]["cache"]["changed"],
        serde_json::json!(["environment"]),
        "{report}"
    );
    assert_eq!(
        report["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["JAVA_HOME"]),
        "{report}"
    );
}
