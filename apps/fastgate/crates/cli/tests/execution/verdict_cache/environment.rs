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
