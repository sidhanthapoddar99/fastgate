use super::*;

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
fn a_changed_inherited_locale_runs_fresh_with_the_new_value() {
    let f = Fixture::new();
    f.write(
        "reporter",
        &REPORTER.replace(
            "printf '%s\\n' \"$VARIANT\"",
            "printf '%s\\n' \"$LANG\" > \"$git_dir/locale\"\nprintf '%s\\n' \"$VARIANT\"",
        ),
    );
    f.prime();
    let before = f.count();
    let report = f.run("two");
    assert_eq!(f.count(), before + 1);
    assert_eq!(
        fs::read_to_string(f.root().join(".git/locale")).unwrap(),
        "C.UTF-8\n"
    );
    assert_eq!(
        report["targets"][0]["cache"]["changed"],
        serde_json::json!(["environment"]),
        "{report}"
    );
}
