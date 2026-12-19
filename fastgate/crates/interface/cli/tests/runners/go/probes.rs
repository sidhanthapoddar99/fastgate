//! A Go target's key asks Go for its release, its settings and its list of packages before the run,
//! and again after it, before a pass is stored. The list is the slow one. It is kept while no file
//! of the checkout moved and the release and the settings say the same.

use super::{project, run};
use crate::common::target;
use serde_json::Value;
use std::fs;

const PASSES: &str = "package fixture\nimport \"testing\"\nfunc TestGood(t *testing.T) {}\n";

/// How many questions the worker asked its tools before `go test` started, and after it ended.
fn asked(doc: &Value) -> (usize, usize) {
    let stages = doc["stages"].as_array().expect("stages");
    let span = |stage: &Value| {
        let at = |name: &str| stage[name].as_f64().expect("a time");
        (at("start_ms"), at("end_ms"))
    };
    let test = stages.iter().find(|stage| stage["name"] == "go_test");
    let (start, end) = span(test.expect("go test ran"));
    let probes = stages
        .iter()
        .filter(|stage| stage["name"] == "cache_tool_probe" && stage["process"] == "worker");
    let times: Vec<_> = probes.map(span).collect();
    let before = times.iter().filter(|(_, ended)| *ended <= start).count();
    let after = times.iter().filter(|(began, _)| *began >= end).count();
    (before, after)
}

fn why(doc: &Value) -> String {
    target(doc, "go")["cache"]["why"].to_string()
}

#[test]
fn the_list_from_before_the_run_keys_the_pass_it_stores() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    for test in [PASSES, &PASSES.replace("Good", "Better")] {
        fs::write(dir.join("fixture_test.go"), test).expect("test");
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        let (before, after) = asked(&doc);
        assert!(before >= 3, "{doc}");
        assert_eq!(after, before - 1, "{}", doc["stages"]);
        assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
    }
}

#[test]
fn a_file_written_during_the_run_asks_for_the_list_again_and_stores_no_pass() {
    let writes = "package fixture\nimport (\"os\"; \"testing\")\n\
                  func TestWrites(t *testing.T) { os.WriteFile(\"made.txt\", nil, 0o600) }\n";
    let sample = project(writes);
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(after, before, "{}", doc["stages"]);
    assert!(!why(&doc).contains("stored"), "{doc}");
}

#[test]
fn workspace_mode_asks_go_list_afresh_after_run() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    let sibling = tempfile::tempdir().expect("sibling workspace module");
    fs::write(
        sibling.path().join("go.mod"),
        "module example.test/tools\n\ngo 1.24\n",
    )
    .expect("sibling go.mod");
    let work = format!("go 1.24\n\nuse (\n\t.\n\t{}\n)\n", sibling.path().display());
    fs::write(dir.join("go.work"), work).expect("go.work");
    crate::common::git(dir, &["add", "go.work"]);
    crate::common::git(dir, &["commit", "-qm", "add tracked go.work"]);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(
        after, before,
        "workspace mode must ask go list afresh after the run: {}",
        doc["stages"]
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

#[test]
fn graph_only_local_replace_asks_go_list_afresh_after_run() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    let tools = tempfile::tempdir().expect("local replace module");
    fs::write(
        tools.path().join("go.mod"),
        "module example.test/tools\n\ngo 1.16\n",
    )
    .expect("tools go.mod");
    let gomod = format!(
        "module example.test/fixture\n\ngo 1.16\n\nreplace example.test/tools => {}\n",
        tools.path().display()
    );
    fs::write(dir.join("go.mod"), gomod).expect("go.mod");
    crate::common::git(dir, &["add", "go.mod"]);
    crate::common::git(dir, &["commit", "-qm", "graph-only local replace"]);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    // Before: version, env, list, mod edit -json (4); after: version, env, fresh list (3, while
    // mod edit -json is reused because app's go.mod did not change).
    assert!(before >= 4, "{doc}");
    assert!(
        after >= 3,
        "local directory replace outside checkout must ask go list afresh after the run (before={before}, after={after}): {}",
        doc["stages"]
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

#[test]
fn in_checkout_local_replace_reuses_go_list_after_run() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::remove_file(dir.join("go.mod")).expect("remove root go.mod");
    fs::create_dir_all(dir.join("app")).expect("app dir");
    fs::create_dir_all(dir.join("lib/used")).expect("lib/used dir");
    fs::write(
        dir.join("lib/go.mod"),
        "module example.test/lib\n\ngo 1.24\n",
    )
    .expect("lib go.mod");
    fs::write(dir.join("lib/go.sum"), "").expect("lib go.sum");
    fs::write(
        dir.join("lib/used/used.go"),
        "package used\nconst Value = \"ok\"\n",
    )
    .expect("used.go");
    fs::write(
        dir.join("app/go.mod"),
        "module example.test/app\n\ngo 1.24\n\nrequire example.test/lib v0.0.0\n\nreplace example.test/lib => ../lib\n",
    )
    .expect("app go.mod");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport (\n\t\"example.test/lib/used\"\n\t\"testing\"\n)\nfunc TestUsed(t *testing.T) {\n\tif used.Value != \"ok\" { t.Fatal(used.Value) }\n}\n",
    )
    .expect("app_test.go");
    let cfg = "\
[target.go]
runner = 'go'
cwd = 'app'
packages = ['./...']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "monorepo local replace"]);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    // Before: version, env, list, mod edit -json (4); after: only version and env (2), reusing both
    // `go list` and `go mod edit -json`.
    assert!(before >= 4, "{doc}");
    assert!(
        after <= before - 2,
        "in-checkout local replace must reuse go list and go mod edit after the run (before={before}, after={after}): {}",
        doc["stages"]
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

#[test]
fn local_replace_reruns_on_used_edit_and_reuses_on_unused_edit() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::remove_file(dir.join("go.mod")).expect("remove root go.mod");
    fs::create_dir_all(dir.join("app")).expect("app dir");
    fs::create_dir_all(dir.join("lib/used")).expect("lib/used dir");
    fs::create_dir_all(dir.join("lib/unused")).expect("lib/unused dir");
    fs::write(
        dir.join("lib/go.mod"),
        "module example.test/lib\n\ngo 1.24\n",
    )
    .expect("lib go.mod");
    fs::write(dir.join("lib/go.sum"), "").expect("lib go.sum");
    fs::write(
        dir.join("lib/used/used.go"),
        "package used\nconst Value = \"ok\"\n",
    )
    .expect("used.go");
    fs::write(
        dir.join("lib/unused/unused.go"),
        "package unused\nconst Other = 1\n",
    )
    .expect("unused.go");
    fs::write(
        dir.join("app/go.mod"),
        "module example.test/app\n\ngo 1.24\n\nrequire example.test/lib v0.0.0\n\nreplace example.test/lib => ../lib\n",
    )
    .expect("app go.mod");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport (\n\t\"example.test/lib/used\"\n\t\"testing\"\n)\nfunc TestUsed(t *testing.T) {\n\tif used.Value != \"ok\" { t.Fatal(used.Value) }\n}\n",
    )
    .expect("app_test.go");
    let cfg = "\
[boundary.app]
paths = ['app/**']
[target.go]
boundary = 'app'
runner = 'go'
cwd = 'app'
packages = ['./...']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "scoped monorepo local replace"]);

    let run_kept = || {
        let mut command = sample.kept_command();
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        if let Some(cache) = super::seed::suite_cache() {
            command.env("GOCACHE", cache);
        }
        let out = command
            .current_dir(dir)
            .args(["run", "go", "--json", "--why"])
            .output()
            .expect("run fastgate");
        crate::common::document(&out)
    };

    // Prime verified pass.
    let (doc, exit) = run_kept();
    assert_eq!(exit, 0, "prime run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    // Edit an unused file inside the local replace: target must reuse its warm pass.
    fs::write(
        dir.join("lib/unused/unused.go"),
        "package unused\nconst Other = 2\n",
    )
    .expect("edit unused");
    let (doc, exit) = run_kept();
    assert_eq!(exit, 0, "unused edit should pass: {doc}");
    assert!(
        !target(&doc, "go")["reused"].is_null(),
        "editing an unused file in a local replace must still reuse the warm pass: {doc}"
    );

    // Edit a used file inside the local replace: target must rerun and fail.
    fs::write(
        dir.join("lib/used/used.go"),
        "package used\nconst Value = \"broken\"\n",
    )
    .expect("edit used");
    let (doc, exit) = run_kept();
    assert_ne!(
        exit, 0,
        "editing a used package in a local replace must rerun and fail: {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    assert!(doc.to_string().contains("TestUsed"), "{doc}");

    // Restore used.go, re-prime, then edit lib/go.sum: target must rerun.
    fs::write(
        dir.join("lib/used/used.go"),
        "package used\nconst Value = \"ok\"\n",
    )
    .expect("restore used");
    let (doc, exit) = run_kept();
    assert_eq!(exit, 0, "re-prime should pass: {doc}");
    fs::write(dir.join("lib/go.sum"), "\n").expect("edit lib go.sum");
    let (doc, exit) = run_kept();
    assert_eq!(exit, 0, "go.sum edit should rerun and pass: {doc}");
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "editing a replaced module's go.sum must invalidate the warm pass and rerun: {doc}"
    );
}

#[test]
fn vendored_source_edit_outside_boundary_invalidates_warm_pass() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::create_dir_all(dir.join("app")).expect("app dir");
    fs::create_dir_all(dir.join("vendor/example.org/lib")).expect("vendor lib dir");
    fs::write(
        dir.join("go.mod"),
        "module example.test/fixture\n\ngo 1.24\n\nrequire example.org/lib v1.0.0\n",
    )
    .expect("go.mod");
    fs::write(
        dir.join("vendor/modules.txt"),
        "# example.org/lib v1.0.0\n## explicit; go 1.24\nexample.org/lib\n",
    )
    .expect("modules.txt");
    fs::write(
        dir.join("vendor/example.org/lib/lib.go"),
        "package lib\nconst Value = \"good\"\n",
    )
    .expect("lib.go");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport (\n\t\"example.org/lib\"\n\t\"testing\"\n)\nfunc TestVendor(t *testing.T) {\n\tif lib.Value != \"good\" { t.Fatalf(\"got %q\", lib.Value) }\n}\n",
    )
    .expect("app_test.go");
    let cfg = "\
[boundary.app]
paths = ['app/**', 'go.mod']
[target.go]
boundary = 'app'
runner = 'go'
packages = ['./app']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = '-mod=vendor'
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(
        dir,
        &["commit", "-qm", "vendored dependency outside boundary"],
    );

    let run_kept = |dir: &std::path::Path| -> (Value, i32) {
        let mut command = sample.kept_command();
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        if let Some(cache) = super::seed::suite_cache() {
            command.env("GOCACHE", cache);
        }
        let out = command
            .current_dir(dir)
            .args(["run", "go", "--json", "--why"])
            .output()
            .expect("run fastgate");
        crate::common::document(&out)
    };

    let (doc, exit) = run_kept(dir);
    assert_eq!(exit, 0, "prime vendor run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    // Edit ONLY the vendored source file outside the boundary; leave vendor/modules.txt unchanged.
    fs::write(
        dir.join("vendor/example.org/lib/lib.go"),
        "package lib\nconst Value = \"broken\"\n",
    )
    .expect("edit vendor source");
    let (doc, exit) = run_kept(dir);
    assert_ne!(
        exit, 0,
        "editing vendored source outside boundary must invalidate the warm pass and fail: {doc}"
    );
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "must not reuse the stale pass after vendor source edit: {doc}"
    );
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_ignored_testdata_embed_changes_during_listing() {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::create_dir_all(dir.join("app")).expect("app");
    fs::create_dir_all(dir.join("lib/testdata/generated")).expect("lib/testdata/generated");
    fs::write(dir.join(".gitignore"), "lib/testdata/generated/\n").expect("gitignore");
    fs::write(dir.join("lib/testdata/base.txt"), "ok\n").expect("base");
    fs::write(
        dir.join("lib/lib.go"),
        "package lib\nimport (\n\t\"embed\"\n\t\"io/fs\"\n)\n//go:embed testdata\nvar Data embed.FS\nfunc HasExtra() bool {\n\t_, err := fs.Stat(Data, \"testdata/generated/extra.txt\")\n\treturn err == nil\n}\n",
    )
    .expect("lib.go");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport (\n\t\"example.test/fixture/lib\"\n\t\"testing\"\n)\nfunc TestEmbed(t *testing.T) {\n\tif lib.HasExtra() {\n\t\tt.Fatal(\"unexpected embedded generated file\")\n\t}\n}\n",
    )
    .expect("app_test.go");
    // Include every Git-visible file in scope (so `has_omitted_under` is false) while leaving
    // Git-ignored `lib/testdata/generated/` outside the ordinary boundary globs.
    let cfg = "\
[boundary.app]
paths = ['app/**', 'lib/*.go', 'lib/testdata/base.txt', 'go.mod', '.fastgate/**']
[target.go]
boundary = 'app'
runner = 'go'
packages = ['./app']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "embed testdata with ignored dir"]);

    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let real_go = locate_go();
    let extra = dir.join("lib/testdata/generated/extra.txt");
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           rm -f \"{arm}\"\n\
           printf 'boom\\n' > \"{extra}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        real_go = real_go,
        extra = extra.display(),
    );
    fs::write(&wrapper, script).expect("wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "prime embed run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "un-armed embed run should reuse warm pass: {doc}");
    assert!(!target(&doc, "go")["reused"].is_null(), "{doc}");

    fs::write(&arm, "").expect("arm");
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_ne!(
        exit, 0,
        "new ignored embed in testdata must invalidate warm hit and run TestEmbed: {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    let doc_text = doc.to_string();
    assert!(doc_text.contains("TestEmbed"), "{doc}");
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_ignored_sub_go_mod_is_removed_during_listing() {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::create_dir_all(dir.join("app")).expect("app");
    fs::create_dir_all(dir.join("sub")).expect("sub dir");
    fs::write(dir.join(".gitignore"), "sub/go.mod\n").expect("gitignore");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport \"testing\"\nfunc TestApp(t *testing.T) {}\n",
    )
    .expect("app test");
    fs::write(
        dir.join("sub/sub_test.go"),
        "package sub\nimport \"testing\"\nfunc TestSubFails(t *testing.T) { t.Fatal(\"sub exposed\") }\n",
    )
    .expect("sub test");
    fs::write(
        dir.join("sub/go.mod"),
        "module example.test/sub\n\ngo 1.24\n",
    )
    .expect("ignored sub/go.mod");
    let cfg = "\
[target.go]
runner = 'go'
packages = ['./...']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "sub excluded by ignored go.mod"]);

    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let real_go = locate_go();
    let sub_mod = dir.join("sub/go.mod");
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           rm -f \"{arm}\" \"{sub_mod}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        real_go = real_go,
        sub_mod = sub_mod.display(),
    );
    fs::write(&wrapper, script).expect("wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(
        exit, 0,
        "prime run with ignored sub/go.mod should pass: {doc}"
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    fs::write(&arm, "").expect("arm");
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_ne!(
        exit, 0,
        "removing ignored sub/go.mod during listing must reject warm hit and run TestSubFails: {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    let doc_text = doc.to_string();
    assert!(doc_text.contains("TestSubFails"), "{doc}");
}

#[cfg(unix)]
fn locate_go() -> String {
    let real_go = std::process::Command::new("sh")
        .args(["-c", "command -v go"])
        .output()
        .expect("locate go");
    assert!(real_go.status.success());
    String::from_utf8(real_go.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

#[cfg(unix)]
fn run_kept_with_path(
    sample: &crate::common::Sample,
    dir: &std::path::Path,
    path: &str,
) -> (Value, i32) {
    let mut command = sample.kept_command();
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    if let Some(cache) = super::seed::suite_cache() {
        command.env("GOCACHE", cache);
    }
    let out = command
        .env("PATH", path)
        .current_dir(dir)
        .args(["run", "go", "--json", "--why"])
        .output()
        .expect("run fastgate");
    crate::common::document(&out)
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_goenv_changes_during_listing() {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    // Add a build-tagged test that fails when GOFLAGS enables `-tags=failtag`.
    fs::write(
        dir.join("tagged_test.go"),
        "//go:build failtag\n\npackage fixture\nimport \"testing\"\nfunc TestTaggedFails(t *testing.T) { t.Fatal(\"failtag enabled\") }\n",
    )
    .expect("tagged test");
    let goenv_dir = tempfile::tempdir().expect("goenv dir");
    let goenv = goenv_dir.path().join("go.env");
    fs::write(&goenv, "GOFLAGS=\n").expect("initial goenv");
    // Point the target at the external GOENV file instead of GOENV=off, without overriding GOFLAGS.
    let cfg = format!(
        "[target.go]\nrunner = 'go'\nthreads = 2\n[target.go.env]\nGOENV = '{}'\nGOTOOLCHAIN = 'local'\n",
        goenv.display()
    );
    crate::common::write_project(dir.join("fastgate.toml"), &cfg).expect("config");
    crate::common::git(
        dir,
        &["add", "fastgate.toml", ".fastgate", "tagged_test.go"],
    );
    crate::common::git(dir, &["commit", "-qm", "goenv and tagged test"]);

    // Wrap `go` identically for both runs so run 2 matches run 1's executable key. Use a FIFO so
    // `go list` deterministically waits for `go env` to finish reading the old GOENV before
    // flipping GOENV to `-tags=failtag`, with an explicit failure if synchronization fails.
    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let sync_fifo = bin_dir.path().join("env_done.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&sync_fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    let real_go = locate_go();
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"env\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           printf 'ok\\n' > \"{fifo}\"\n\
           exit $status\n\
         fi\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           if ! read -r token < \"{fifo}\" || [ \"$token\" != \"ok\" ]; then\n\
             echo 'wrapper sync failed' >&2\n\
             exit 99\n\
           fi\n\
           rm -f \"{arm}\"\n\
           printf 'GOFLAGS=-tags=failtag\\n' > \"{goenv}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        fifo = sync_fifo.display(),
        real_go = real_go,
        goenv = goenv.display(),
    );
    fs::write(&wrapper, script).expect("write go wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");

    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // First run primes a warm verified pass under GOFLAGS="".
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "prime run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    // Confirm an un-armed second run genuinely reuses the warm pass.
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "un-armed run should pass: {doc}");
    assert!(
        !target(&doc, "go")["reused"].is_null(),
        "un-armed run should hit the warm pass: {doc}"
    );

    // Arm the wrapper so the next run's `go list` mutates GOENV before returning.
    fs::write(&arm, "").expect("arm trigger");
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_ne!(
        exit, 0,
        "warm hit must be rejected and the failing build-tagged test must run: {doc}"
    );
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "must not reuse the stale pass: {doc}"
    );
    let doc_text = doc.to_string();
    assert!(
        doc_text.contains("TestTaggedFails") && doc_text.contains("failtag enabled"),
        "expected TestTaggedFails failure output, got: {doc}"
    );
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_same_pkg_test_only_embed_changes_during_listing() {
    assert_test_only_embed_invalidates_warm_hit(false);
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_external_test_only_embed_changes_during_listing() {
    assert_test_only_embed_invalidates_warm_hit(true);
}

#[cfg(unix)]
fn assert_test_only_embed_invalidates_warm_hit(external_pkg: bool) {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::create_dir_all(dir.join("app/testdata/generated")).expect("testdata/generated");
    fs::write(dir.join(".gitignore"), "app/testdata/generated/\n").expect("gitignore");
    fs::write(dir.join("app/testdata/base.txt"), "ok\n").expect("base");
    // Production file has NO embeds at all.
    fs::write(dir.join("app/app.go"), "package app\n").expect("app.go");
    let (file_name, pkg_decl) = if external_pkg {
        ("app/ext_test.go", "package app_test")
    } else {
        ("app/app_test.go", "package app")
    };
    fs::write(
        dir.join(file_name),
        format!(
            "{pkg_decl}\nimport (\n\t\"embed\"\n\t\"io/fs\"\n\t\"testing\"\n)\n//go:embed testdata\nvar Data embed.FS\nfunc TestOnlyEmbed(t *testing.T) {{\n\tif _, err := fs.Stat(Data, \"testdata/generated/extra.txt\"); err == nil {{\n\t\tt.Fatal(\"unexpected test-only embedded file\")\n\t}}\n}}\n"
        ),
    )
    .expect("test file");
    // Include every Git-visible file in scope (so `has_omitted_under` is false) while leaving
    // Git-ignored `app/testdata/generated/` outside the ordinary boundary globs.
    let cfg = "\
[boundary.app]
paths = ['app/*.go', 'app/testdata/base.txt', 'go.mod', '.fastgate/**']
[target.go]
boundary = 'app'
runner = 'go'
packages = ['./app']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "test-only embed"]);

    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let real_go = locate_go();
    let extra = dir.join("app/testdata/generated/extra.txt");
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           rm -f \"{arm}\"\n\
           printf 'boom\\n' > \"{extra}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        real_go = real_go,
        extra = extra.display(),
    );
    fs::write(&wrapper, script).expect("wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "prime run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "un-armed run should reuse warm pass: {doc}");
    assert!(!target(&doc, "go")["reused"].is_null(), "{doc}");

    fs::write(&arm, "").expect("arm");
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_ne!(
        exit, 0,
        "test-only embed in ignored testdata must reject warm hit (external={external_pkg}): {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    let doc_text = doc.to_string();
    assert!(
        doc_text.contains("TestOnlyEmbed")
            && doc_text.contains("unexpected test-only embedded file"),
        "{doc}"
    );
}

#[cfg(unix)]
#[test]
fn quoted_graph_only_local_replace_with_real_mvs_bump_invalidates_pass() {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::remove_file(dir.join("go.mod")).expect("remove root go.mod");
    for sub in ["app", "lib", "tools", "x74ools", "dep1", "dep2"] {
        fs::create_dir_all(dir.join(sub)).expect(sub);
    }
    fs::write(
        dir.join("dep1/go.mod"),
        "module example.test/dep\n\ngo 1.16\n",
    )
    .expect("dep1 go.mod");
    fs::write(
        dir.join("dep1/dep.go"),
        "package dep\nconst Ver = \"v1.0.0\"\n",
    )
    .expect("dep1.go");
    fs::write(
        dir.join("dep2/go.mod"),
        "module example.test/dep\n\ngo 1.16\n",
    )
    .expect("dep2 go.mod");
    fs::write(
        dir.join("dep2/dep.go"),
        "package dep\nconst Ver = \"v1.1.0\"\n",
    )
    .expect("dep2.go");
    fs::write(
        dir.join("lib/go.mod"),
        "module example.test/lib\n\ngo 1.16\n\nrequire example.test/dep v1.0.0\n",
    )
    .expect("lib go.mod");
    fs::write(
        dir.join("lib/lib.go"),
        "package lib\nimport \"example.test/dep\"\nfunc Ver() string { return dep.Ver }\n",
    )
    .expect("lib.go");
    fs::write(
        dir.join("tools/go.mod"),
        "module example.test/tools\n\ngo 1.16\n\nrequire example.test/dep v1.0.0\n",
    )
    .expect("tools go.mod");
    // Decoy directory matching naive backslash stripping of `"../\x74ools"`.
    fs::write(
        dir.join("x74ools/go.mod"),
        "module example.test/x74ools\n\ngo 1.16\n",
    )
    .expect("decoy go.mod");
    // Unpruned go 1.16 graph: app requires both lib and graph-only tools; tools is replaced via a
    // Go hex-escaped quoted path that names `../tools`, not `../x74ools`.
    fs::write(
        dir.join("app/go.mod"),
        "module example.test/app\n\ngo 1.16\n\nrequire (\n\texample.test/lib v0.0.0\n\texample.test/tools v0.0.0\n)\n\nreplace (\n\texample.test/lib => ../lib\n\texample.test/tools => \"../\\x74ools\"\n\texample.test/dep v1.0.0 => ../dep1\n\texample.test/dep v1.1.0 => ../dep2\n)\n",
    )
    .expect("app go.mod");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport (\n\t\"example.test/lib\"\n\t\"testing\"\n)\nfunc TestDep(t *testing.T) {\n\tif lib.Ver() != \"v1.0.0\" {\n\t\tt.Fatalf(\"got %s\", lib.Ver())\n\t}\n}\n",
    )
    .expect("app_test.go");
    // Scope to everything EXCEPT `tools/**`, keeping the decoy `x74ools/**` in scope.
    let cfg = "\
[boundary.app]
paths = ['app/**', 'lib/**', 'dep1/**', 'dep2/**', 'x74ools/**']
[target.go]
boundary = 'app'
runner = 'go'
cwd = 'app'
packages = ['./...']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOPROXY = 'off'
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(dir, &["commit", "-qm", "quoted graph-only local replace"]);

    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let real_go = locate_go();
    let tools_mod = dir.join("tools/go.mod");
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           rm -f \"{arm}\"\n\
           printf 'module example.test/tools\\n\\ngo 1.16\\n\\nrequire example.test/dep v1.1.0\\n' > \"{tools_mod}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        real_go = real_go,
        tools_mod = tools_mod.display(),
    );
    fs::write(&wrapper, script).expect("wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_eq!(exit, 0, "prime run at dep v1.0.0 should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    // During lookup's `go list`, raise tools/go.mod's minimum for example.test/dep to v1.1.0.
    // Confirmation must recognize `tools/go.mod` (not decoy `x74ools/go.mod`), re-list, reject the
    // stale warm pass, and fail `TestDep` with `got v1.1.0`.
    fs::write(&arm, "").expect("arm");
    let (doc, exit) = run_kept_with_path(&sample, dir, &path);
    assert_ne!(
        exit, 0,
        "raising dep minimum in quoted graph-only replace during listing must reject warm pass and fail: {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    let doc_text = doc.to_string();
    assert!(
        doc_text.contains("TestDep") && doc_text.contains("got v1.1.0"),
        "{doc}"
    );
}

#[test]
fn root_module_with_readme_reuses_go_list_while_out_of_scope_tagged_go_relists() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    fs::remove_file(dir.join("fixture_test.go")).expect("remove root test");
    fs::create_dir_all(dir.join("app")).expect("app dir");
    fs::write(dir.join("README.md"), "# docs outside boundary\n").expect("readme");
    fs::write(
        dir.join("app/app_test.go"),
        "package app\nimport \"testing\"\nfunc TestApp(t *testing.T) {}\n",
    )
    .expect("app test");
    let cfg = "\
[boundary.app]
paths = ['app/**', 'go.mod']
[target.go]
boundary = 'app'
runner = 'go'
packages = ['./app']
threads = 2
[target.go.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), cfg).expect("config");
    crate::common::git(dir, &["add", "-A"]);
    crate::common::git(
        dir,
        &["commit", "-qm", "root module with readme outside boundary"],
    );

    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "root module with README should pass: {doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(
        after,
        before - 1,
        "unrelated README outside boundary must not disable go list reuse: {}",
        doc["stages"]
    );

    // Add a tracked build-tagged .go file outside the boundary: now go list must re-ask afresh.
    fs::create_dir_all(dir.join("lib")).expect("lib dir");
    fs::write(
        dir.join("lib/tagged.go"),
        "//go:build ignore\n\npackage lib\n",
    )
    .expect("tagged go");
    crate::common::git(dir, &["add", "lib/tagged.go"]);
    crate::common::git(dir, &["commit", "-qm", "out of scope tagged go file"]);

    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(
        exit, 0,
        "run with out-of-scope tagged .go should pass: {doc}"
    );
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(
        after, before,
        "omitted .go file under root module must ask go list afresh: {}",
        doc["stages"]
    );
}
