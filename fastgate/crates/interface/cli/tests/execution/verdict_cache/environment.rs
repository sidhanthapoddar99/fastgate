use super::*;
use crate::common::target;

#[test]
fn queued_verdicts_keep_the_metered_tmpdir() {
    let f = Fixture::new();
    let ram = f.sample.runtime();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "test -d \"$TMPDIR\"\nprintf '%s\\n' \"$TMPDIR\" > \"$git_dir/tmpdir\"\ntouch \"$TMPDIR/work\"\nprintf '%s\\n' \"$VARIANT\"",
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
    // Only a run that starts the command writes the note again.
    let metered = || {
        let note = f.root().join(".git/tmpdir");
        let path = fs::read_to_string(&note).unwrap();
        fs::remove_file(note).unwrap();
        let path = Path::new(path.trim());
        assert!(path.starts_with(&ram) && path.ends_with("data"), "{path:?}");
        assert!(!path.exists(), "{path:?} survived lease retirement");
        let queue = path.ancestors().nth(2).unwrap();
        assert!(!queue.exists(), "{queue:?} is left with no run in it");
        path.to_owned()
    };
    invoke();
    let first = metered();

    f.configure(&CONFIG.replace(
        "VARIANT = 'fixture'",
        "VARIANT = 'fixture', TMPDIR = '/tmp', FG_TEMP_CONTROL = 'override'",
    ));
    let origin = invoke()["run_id"].clone();
    assert_eq!(metered(), first, "the next run takes the free folder");
    let run = invoke();
    assert_reused(&run, &["t"]);
    assert!(!f.root().join(".git/tmpdir").exists());
    assert_eq!(run["targets"][0]["cache"]["origin"], origin, "{run}");
}

#[test]
fn a_target_sees_the_same_variables_whether_or_not_it_may_reuse_a_pass() {
    let f = Fixture::new();
    f.configure(&format!(
        "{CONFIG}\n[target.ambient]\nboundary = 'suite'\nrunner = 'command'\ncommand = ['./ambient']\njunit = true\ncache-inputs = 'never'\n"
    ));
    let print_environment = r#"printf '%s\n' "${HOME-unset}" "${USER-unset}" "${GOPATH-unset}" "${XDG_CONFIG_HOME-unset}" "${XDG_CACHE_HOME-unset}" "${XDG_DATA_HOME-unset}""#;
    let tally = "printf '%s\\n' \"$VARIANT\" >> \"$git_dir/executions\"";
    f.write(
        "reporter",
        &REPORTER.replace(
            tally,
            &format!("{print_environment} > \"$git_dir/eligible-env\"\n{tally}"),
        ),
    );
    crate::common::write_script(
        &f.root().join("ambient"),
        &REPORTER.replace(
            tally,
            &format!("{print_environment} > \"$git_dir/ambient-env\""),
        ),
    );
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

    let invoke_cached = || {
        f.write(".git/ambient-env", "awaiting the next launch");
        let doc = invoke(true);
        assert_eq!(read("ambient-env"), ambient);
        assert_eq!(read("eligible-env"), ambient);
        assert!(target(&doc, "ambient")["reused"].is_null(), "{doc}");
        doc
    };
    invoke_cached();
    assert_reused(&invoke_cached(), &["t"]);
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
    let report = f.assert_reused();
    let cache = &report["targets"][0]["cache"];
    assert_eq!(
        cache["origin"], public["targets"][0]["reused"]["origin"],
        "{report}"
    );

    // Force a fresh launch so the reporter checks the actual child PATH.
    f.run("two");
}

#[test]
fn an_executable_only_in_a_private_search_directory_cannot_pass() {
    let mut f = Fixture::new();
    f.configure(&CONFIG.replace("./reporter", "reporter"));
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
    // This form of `env` takes an option before the program it starts.
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace("#!/bin/sh", "#!/usr/bin/env -S -u UNSET sh"),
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
fn a_terminals_own_values_share_a_verdict_and_an_unknown_one_is_named() {
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "printf '%s %s\\n' \"${HC_TERMINAL_ID-unset}\" \"${FG_FIXTURE_SESSION-unset}\" > \"$git_dir/session\"\nprintf '%s\\n' \"$VARIANT\"",
        ),
    );
    let invoke = |terminal, unknown, cache: bool| {
        let mut command = f.command("one");
        command.args(["run", "--json", "t"]);
        if !cache {
            command.arg("--no-cache");
        }
        command.env("FG_FIXTURE_SESSION", unknown);
        for name in ["HC_TERMINAL_ID", "OLDPWD", "SHLVL"] {
            command.env(name, terminal);
        }
        passed(command.output().unwrap())
    };
    let session = || fs::read_to_string(f.root().join(".git/session")).unwrap();
    invoke("first", "first", false);
    assert_eq!(session(), "unset first\n");
    let origin = invoke("first", "first", true)["run_id"].clone();
    assert_eq!(session(), "unset first\n");

    let before = f.count();
    let run = invoke("second", "first", true);
    assert_eq!(f.count(), before, "{run}");
    assert_eq!(run["targets"][0]["cache"]["origin"], origin, "{run}");

    let run = invoke("second", "second", true);
    assert_eq!(f.count(), before + 1, "{run}");
    assert_eq!(
        run["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["FG_FIXTURE_SESSION"]),
        "{run}"
    );
}

/// The target never sees the inherited value, because its own `env` sets the same name.
#[test]
fn an_inherited_value_that_the_targets_own_env_hides_keeps_the_pass() {
    let f = Fixture::new();
    let run = |inherited: &str| {
        let mut command = f.command("one");
        let command = command.env("VARIANT", inherited);
        passed(
            command
                .args(["run", "--cache", "--json", "t"])
                .output()
                .unwrap(),
        )
    };
    run("first");
    let before = f.count();
    let report = run("second");
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &["t"]);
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
    let before = f.count();
    let report = passed(
        f.command("one")
            .env("LANG", "fr_FR.UTF-8")
            .env("LC_ALL", "fr_FR.UTF-8")
            .args(["run", "--cache", "--json", "t"])
            .output()
            .unwrap(),
    );
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &["t"]);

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

#[test]
fn a_run_inside_a_database_session_neither_keeps_nor_reuses_a_pass() {
    let f = Fixture::new();
    let state = |name: Option<&str>| {
        let mut command = f.command("one");
        command.envs(name.map(|name| (name, "/nothing")));
        let report = passed(command.args(["run", "--json", "t"]).output().unwrap());
        target(&report, "t")["cache"].clone()
    };
    for name in [
        "FASTGATE_DB_RUN_FILE",
        "FASTGATE_DB_CONTROL_SOCKET",
        "FASTGATE_DB_WORKER_URLS",
    ] {
        let cache = state(Some(name));
        assert_eq!(cache["state"], "fresh", "{name}: {cache}");
        assert!(
            cache["why"]
                .as_str()
                .unwrap()
                .contains("inside a database session"),
            "{cache}"
        );
    }
    assert_eq!(state(None)["state"], "fresh", "nothing was kept above");
    assert_eq!(state(None)["state"], "reused");
}
