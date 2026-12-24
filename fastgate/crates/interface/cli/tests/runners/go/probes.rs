//! A Go target's key asks Go for its release, its settings and its list of packages before the run,
//! and again after it, before a pass is stored. The list is the slow one. It is kept while no file
//! of the checkout moved and the release and the settings say the same.

use super::{project, run};
use crate::common::{Sample, commit, document, fixture::shim, go_seed, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const PASSES: &str = "package fixture\nimport \"testing\"\nfunc TestGood(t *testing.T) {}\n";

/// The module at the root of a checkout, whose packages the tests below name.
const ROOT: (&str, &str) = ("go.mod", "module example.test/fixture\n\ngo 1.24\n");
const PLAIN: &str = "GOFLAGS = ''";

/// A commit of `files` and a target `go`. `keys` are the lines of its config up to the end of the
/// target's own, and `env` more settings of Go beside those that keep this machine's out.
fn module(files: &[(&str, &str)], keys: &str, env: &str) -> Sample {
    let sample = go_seed::sample();
    let dir = sample.dir.path();
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("remove template settings");
    for (path, text) in files {
        sample.write(path, text);
    }
    let config = format!(
        "{keys}\nrunner = 'go'\nparallel = true\n[target.go.env]\nGOENV = 'off'\nGOTOOLCHAIN = 'local'\n{env}\n"
    );
    crate::common::write_project(dir.join("fastgate.toml"), config).expect("config");
    commit(dir, "a Go module");
    sample
}

/// The report and exit code of a run that can answer from the pass of an earlier one, with
/// `path` in place of this process's `PATH`.
fn kept(sample: &Sample, path: Option<&str>) -> (Value, i32) {
    let mut command = sample.kept_command();
    for name in ["GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    command.env("GOCACHE", go_seed::cache(sample.home.path()));
    command.envs(path.map(|path| ("PATH", path)));
    let out = command.args(["run", "go", "--json", "--why"]).output();
    document(&out.expect("run fastgate"))
}

/// The first run of the target passes and stores its pass.
#[track_caller]
fn stores(sample: &Sample, path: Option<&str>) {
    let (doc, exit) = kept(sample, path);
    assert_eq!(exit, 0, "the first run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

/// A `go` on the search path that changes a file while a run lists the packages, once the file
/// `arm` is there. Every run uses it, so the program is the same in each key.
struct Armed {
    arm: PathBuf,
    path: String,
    _bin: tempfile::TempDir,
}

impl Armed {
    /// After the armed `go list` it runs `after_list` in the sample's checkout.
    fn new(sample: &Sample, after_list: &str) -> Self {
        let dir = sample.dir.path().display();
        Self::with(|arm| {
            format!(
                "if [ \"$1\" = list ] && [ -f '{arm}' ]; then\n\
                 \"$real\" \"$@\"\nstatus=$?\nrm -f '{arm}'\ncd '{dir}'\n{after_list}\nexit $status\nfi",
                arm = arm.display()
            )
        })
    }

    /// With this body before the real `go`, from the path of `arm`.
    fn with(body: impl FnOnce(&Path) -> String) -> Self {
        let bin = tempfile::tempdir().expect("bin dir");
        let arm = bin.path().join("arm");
        let path = shim(bin.path(), "go", &body(&arm));
        Self {
            arm,
            path,
            _bin: bin,
        }
    }

    /// A run stores a pass and the next one reuses it. The run whose list the change meets must
    /// not, and fails with all of `failing`.
    #[track_caller]
    fn never_reuses(&self, sample: &Sample, failing: &[&str]) {
        let path = Some(self.path.as_str());
        stores(sample, path);
        let (doc, exit) = kept(sample, path);
        assert_eq!(exit, 0, "a run without a change should pass: {doc}");
        let reused = !target(&doc, "go")["reused"].is_null();
        assert!(reused, "a run without a change should reuse: {doc}");

        fs::write(&self.arm, "").expect("arm");
        let (doc, exit) = kept(sample, path);
        assert!(!self.arm.exists(), "no `go list` met the change: {doc}");
        assert_ne!(
            exit, 0,
            "the run must not pass over a file that changed during `go list`: {doc}"
        );
        let reused = !target(&doc, "go")["reused"].is_null();
        assert!(
            !reused,
            "the stored pass must not answer for a file that changed during `go list`: {doc}"
        );
        for part in failing {
            assert!(doc.to_string().contains(part), "{part}: {doc}");
        }
    }
}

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

/// A test makes a package in a folder that Git ignores and `.fastignore` leaves out. It is no input,
/// so the list stays, unless a target takes the folder back with a read, its own or another's.
#[test]
fn a_package_made_in_a_folder_that_a_read_takes_back_asks_for_the_list_again() {
    let writes = "package app\nimport (\"os\"; \"testing\")\nfunc TestMakes(t *testing.T) {\n\
                  \tos.MkdirAll(\"../gen\", 0o700)\n\
                  \tos.WriteFile(\"../gen/gen.go\", []byte(\"package gen\\n\"), 0o600)\n}\n";
    let files = [ROOT, (".gitignore", "gen/\n"), ("app/app_test.go", writes)];
    let other = "[target.other]\nrunner = 'command'\ncommand = ['true']\nreads = ['gen/**']\n";
    for (before, own, again) in [("", "", 0), ("", "reads = ['gen/**']", 1), (other, "", 1)] {
        let keys = format!("{before}[target.go]\npackages = ['./...']\n{own}");
        let sample = module(&files, &keys, PLAIN);
        let dir = sample.dir.path();
        sample.write(".fastignore", "gen/\n");
        commit(dir, "leave the made packages out");
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        let (before, after) = asked(&doc);
        assert!(before >= 3, "{doc}");
        assert_eq!(after, before - 1 + again, "{keys}: {}", doc["stages"]);
    }
}

#[test]
fn a_workspace_with_a_module_outside_the_checkout_asks_go_list_afresh_after_run() {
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
    // Beside the same questions Go says which modules the workspace names, one of them outside.
    assert_eq!(
        after,
        before + 1,
        "a module outside the checkout must ask go list afresh after the run: {}",
        doc["stages"]
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

/// A workspace whose modules all lie in the checkout has its packages listed once in a run, whether
/// the tests run or an earlier pass answers. Neither Go's own file of sums, which Git ignores here,
/// nor a README beside an embedded folder changes that, and an edit to the sums still ends the pass.
#[test]
fn a_workspace_in_the_checkout_has_its_packages_listed_once_a_run() {
    let embeds = "package fixture\nimport (\"embed\"; \"testing\")\n//go:embed site\n\
                  var site embed.FS\nfunc TestGood(t *testing.T) { site.ReadDir(\".\") }\n";
    let files = [
        ROOT,
        ("fixture_test.go", embeds),
        ("site/page.txt", "x"),
        ("README.md", "x"),
        ("go.work", "go 1.24\n\nuse (\n\t.\n\t./tools\n)\n"),
        ("tools/go.mod", "module example.test/tools\n\ngo 1.24\n"),
        (".gitignore", "go.work.sum\n"),
        ("go.work.sum", ""),
    ];
    let sample = module(&files, "[target.go]\npackages = ['.']", PLAIN);
    let go = Armed::with(|arm| {
        format!(
            "if [ \"$1\" = list ]; then echo listed >> '{}'; fi",
            arm.display()
        )
    });
    let listed = |why: &str, wanted: usize| {
        let calls = fs::read_to_string(&go.arm).expect("the packages are listed");
        assert_eq!(calls.lines().count(), wanted, "{why}");
        fs::remove_file(&go.arm).expect("forget the calls");
    };
    let path = Some(go.path.as_str());
    stores(&sample, path);
    // Once for the key, and once with the imports that the runner needs.
    listed("a run that tests", 2);
    let (doc, exit) = kept(&sample, path);
    assert_eq!(exit, 0, "{doc}");
    assert!(!target(&doc, "go")["reused"].is_null(), "{doc}");
    listed("a run that an earlier pass answers", 1);

    // The look leaves this README unread too, but the package embeds it.
    for file in ["site/README.md", "go.work.sum"] {
        sample.write(file, "changed\n");
        let (doc, exit) = kept(&sample, path);
        assert_eq!(exit, 0, "{file}: {doc}");
        assert!(target(&doc, "go")["reused"].is_null(), "{file}: {doc}");
    }
    fs::remove_file(&go.arm).expect("forget the calls");
    let (doc, _) = kept(&sample, path);
    assert!(!target(&doc, "go")["reused"].is_null(), "{doc}");
    listed("a run with a file unread where files are embedded", 2);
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

/// Module `app`, whose test reads a value of `lib`, which it replaces with the folder beside it.
fn replaced_lib(keys: &str) -> Sample {
    let files = [
        ("lib/go.mod", "module example.test/lib\n\ngo 1.24\n"),
        ("lib/go.sum", ""),
        ("lib/used/used.go", "package used\nconst Value = \"ok\"\n"),
        ("lib/unused/unused.go", "package unused\nconst Other = 1\n"),
        (
            "app/go.mod",
            "module example.test/app\n\ngo 1.24\n\nrequire example.test/lib v0.0.0\n\nreplace example.test/lib => ../lib\n",
        ),
        (
            "app/app_test.go",
            "package app\nimport (\n\t\"example.test/lib/used\"\n\t\"testing\"\n)\nfunc TestUsed(t *testing.T) {\n\tif used.Value != \"ok\" { t.Fatal(used.Value) }\n}\n",
        ),
    ];
    module(&files, keys, PLAIN)
}

#[test]
fn in_checkout_local_replace_reuses_go_list_after_run() {
    let sample = replaced_lib("[target.go]\ncwd = 'app'\npackages = ['./...']");
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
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
    let sample = replaced_lib(
        "[boundary.app]\npaths = ['app/**']\n[target.go]\nboundary = 'app'\ncwd = 'app'\npackages = ['./...']",
    );
    stores(&sample, None);

    // Edit an unused file inside the local replace: target must reuse its warm pass.
    sample.write("lib/unused/unused.go", "package unused\nconst Other = 2\n");
    let (doc, exit) = kept(&sample, None);
    assert_eq!(exit, 0, "unused edit should pass: {doc}");
    assert!(
        !target(&doc, "go")["reused"].is_null(),
        "editing an unused file in a local replace must still reuse the warm pass: {doc}"
    );

    // Edit a used file inside the local replace: target must rerun and fail.
    sample.write(
        "lib/used/used.go",
        "package used\nconst Value = \"broken\"\n",
    );
    let (doc, exit) = kept(&sample, None);
    assert_ne!(
        exit, 0,
        "editing a used package in a local replace must rerun and fail: {doc}"
    );
    assert!(target(&doc, "go")["reused"].is_null(), "{doc}");
    assert!(doc.to_string().contains("TestUsed"), "{doc}");

    // Restore used.go, re-prime, then edit lib/go.sum: target must rerun.
    sample.write("lib/used/used.go", "package used\nconst Value = \"ok\"\n");
    let (doc, exit) = kept(&sample, None);
    assert_eq!(exit, 0, "re-prime should pass: {doc}");
    sample.write("lib/go.sum", "\n");
    let (doc, exit) = kept(&sample, None);
    assert_eq!(exit, 0, "go.sum edit should rerun and pass: {doc}");
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "editing a replaced module's go.sum must invalidate the warm pass and rerun: {doc}"
    );
}

#[test]
fn vendored_source_edit_outside_boundary_invalidates_warm_pass() {
    let files = [
        (
            "go.mod",
            "module example.test/fixture\n\ngo 1.24\n\nrequire example.org/lib v1.0.0\n",
        ),
        (
            "vendor/modules.txt",
            "# example.org/lib v1.0.0\n## explicit; go 1.24\nexample.org/lib\n",
        ),
        (
            "vendor/example.org/lib/lib.go",
            "package lib\nconst Value = \"good\"\n",
        ),
        (
            "app/app_test.go",
            "package app\nimport (\n\t\"example.org/lib\"\n\t\"testing\"\n)\nfunc TestVendor(t *testing.T) {\n\tif lib.Value != \"good\" { t.Fatalf(\"got %q\", lib.Value) }\n}\n",
        ),
    ];
    let keys = "[boundary.app]\npaths = ['app/**', 'go.mod']\n[target.go]\nboundary = 'app'\npackages = ['./app']";
    let sample = module(&files, keys, "GOFLAGS = '-mod=vendor'");
    stores(&sample, None);

    // Edit ONLY the vendored source file outside the boundary; leave vendor/modules.txt unchanged.
    sample.write(
        "vendor/example.org/lib/lib.go",
        "package lib\nconst Value = \"broken\"\n",
    );
    let (doc, exit) = kept(&sample, None);
    assert_ne!(
        exit, 0,
        "editing vendored source outside boundary must invalidate the warm pass and fail: {doc}"
    );
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "must not reuse the stale pass after vendor source edit: {doc}"
    );
}

#[test]
fn warm_hit_rejects_stale_pass_when_ignored_testdata_embed_changes_during_listing() {
    let files = [
        ROOT,
        (".gitignore", "lib/testdata/generated/\n"),
        ("lib/testdata/base.txt", "ok\n"),
        (
            "lib/lib.go",
            "package lib\nimport (\n\t\"embed\"\n\t\"io/fs\"\n)\n//go:embed testdata\nvar Data embed.FS\nfunc HasExtra() bool {\n\t_, err := fs.Stat(Data, \"testdata/generated/extra.txt\")\n\treturn err == nil\n}\n",
        ),
        (
            "app/app_test.go",
            "package app\nimport (\n\t\"example.test/fixture/lib\"\n\t\"testing\"\n)\nfunc TestEmbed(t *testing.T) {\n\tif lib.HasExtra() {\n\t\tt.Fatal(\"unexpected embedded generated file\")\n\t}\n}\n",
        ),
    ];
    // Include every Git-visible file in scope (so `has_omitted_under` is false) while leaving
    // Git-ignored `lib/testdata/generated/` outside the ordinary boundary globs.
    let keys = "[boundary.app]\npaths = ['app/**', 'lib/*.go', 'lib/testdata/base.txt', 'go.mod', '.fastgate/**']\n[target.go]\nboundary = 'app'\npackages = ['./app']";
    let sample = module(&files, keys, PLAIN);
    fs::create_dir_all(sample.dir.path().join("lib/testdata/generated")).expect("generated");
    Armed::new(&sample, "echo boom > lib/testdata/generated/extra.txt")
        .never_reuses(&sample, &["TestEmbed"]);
}

/// `.fastignore` leaves the folder out, and a read of the target takes it back, so a test that
/// appears there counts.
#[test]
fn warm_hit_rejects_stale_pass_when_a_test_appears_in_a_folder_that_a_read_takes_back() {
    let files = [
        ROOT,
        (".gitignore", "gen/\n"),
        (
            "app/app_test.go",
            "package app\nimport \"testing\"\nfunc TestApp(t *testing.T) {}\n",
        ),
    ];
    let keys = "[target.go]\npackages = ['./...']\nreads = ['gen/**']";
    let sample = module(&files, keys, PLAIN);
    sample.write(".fastignore", "gen/\n");
    commit(sample.dir.path(), "leave the made packages out");
    let made = "mkdir -p gen\nprintf 'package gen\\nimport \"testing\"\\n\
                func TestMade(t *testing.T) { t.Fatal() }\\n' > gen/made_test.go";
    Armed::new(&sample, made).never_reuses(&sample, &["TestMade"]);
}

/// The vendored packages of a workspace lie beside `go.work`, which may be in no module's folder.
#[test]
fn warm_hit_rejects_stale_pass_when_a_file_appears_among_a_workspace_s_vendored_ones() {
    let files = [
        (".gitignore", "made.go\n"),
        ("go.work", "go 1.24\n\nuse ./app\n"),
        (
            "app/go.mod",
            "module example.test/app\n\ngo 1.24\n\nrequire example.org/lib v1.0.0\n",
        ),
        (
            "app/app_test.go",
            "package app\nimport (\n\t\"example.org/lib\"\n\t\"testing\"\n)\n\
             func TestVendor(t *testing.T) {\n\tif lib.Value != \"good\" { t.Fatal() }\n}\n",
        ),
        (
            "vendor/modules.txt",
            "## workspace\n# example.org/lib v1.0.0\n## explicit; go 1.24\nexample.org/lib\n",
        ),
        (
            "vendor/example.org/lib/lib.go",
            "package lib\nvar Value = \"good\"\n",
        ),
    ];
    let sample = module(&files, "[target.go]\npackages = ['./app']", PLAIN);
    let made = "printf 'package lib\\nfunc init() { Value = \"bad\" }\\n' > vendor/example.org/lib/made.go";
    Armed::new(&sample, made).never_reuses(&sample, &["TestVendor"]);
}

#[test]
fn warm_hit_rejects_stale_pass_when_ignored_sub_go_mod_is_removed_during_listing() {
    let files = [
        ROOT,
        (".gitignore", "sub/go.mod\n"),
        (
            "app/app_test.go",
            "package app\nimport \"testing\"\nfunc TestApp(t *testing.T) {}\n",
        ),
        (
            "sub/sub_test.go",
            "package sub\nimport \"testing\"\nfunc TestSubFails(t *testing.T) { t.Fatal(\"sub exposed\") }\n",
        ),
        ("sub/go.mod", "module example.test/sub\n\ngo 1.24\n"),
    ];
    let sample = module(&files, "[target.go]\npackages = ['./...']", PLAIN);
    Armed::new(&sample, "rm -f sub/go.mod").never_reuses(&sample, &["TestSubFails"]);
}

#[test]
fn warm_hit_rejects_stale_pass_when_goenv_changes_during_listing() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    // Add a build-tagged test that fails when GOFLAGS enables `-tags=failtag`.
    sample.write(
        "tagged_test.go",
        "//go:build failtag\n\npackage fixture\nimport \"testing\"\nfunc TestTaggedFails(t *testing.T) { t.Fatal(\"failtag enabled\") }\n",
    );
    let goenv_dir = tempfile::tempdir().expect("goenv dir");
    let goenv = goenv_dir.path().join("go.env");
    fs::write(&goenv, "GOFLAGS=\n").expect("initial goenv");
    // Point the target at the external GOENV file instead of GOENV=off, without overriding GOFLAGS.
    let cfg = format!(
        "[target.go]\nrunner = 'go'\nparallel = true\n[target.go.env]\nGOENV = '{}'\nGOTOOLCHAIN = 'local'\n",
        goenv.display()
    );
    crate::common::write_project(dir.join("fastgate.toml"), &cfg).expect("config");
    commit(dir, "goenv and tagged test");

    // Use a FIFO so `go list` deterministically waits for `go env` to finish reading the old GOENV
    // before flipping GOENV to `-tags=failtag`, with an explicit failure if synchronization fails.
    let sync_fifo = goenv_dir.path().join("env_done.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&sync_fifo)
        .status();
    assert!(made.expect("mkfifo").success());
    let armed = Armed::with(|arm| {
        format!(
            "if [ \"$1\" = \"env\" ] && [ -f \"{arm}\" ]; then\n\
               \"$real\" \"$@\"\n\
               status=$?\n\
               printf 'ok\\n' > \"{fifo}\"\n\
               exit $status\n\
             fi\n\
             if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
               \"$real\" \"$@\"\n\
               status=$?\n\
               if ! read -r token < \"{fifo}\" || [ \"$token\" != \"ok\" ]; then\n\
                 echo 'wrapper sync failed' >&2\n\
                 exit 99\n\
               fi\n\
               rm -f \"{arm}\"\n\
               printf 'GOFLAGS=-tags=failtag\\n' > \"{goenv}\"\n\
               exit $status\n\
             fi",
            arm = arm.display(),
            fifo = sync_fifo.display(),
            goenv = goenv.display(),
        )
    });
    armed.never_reuses(&sample, &["TestTaggedFails", "failtag enabled"]);
}

#[test]
fn warm_hit_rejects_stale_pass_when_same_pkg_test_only_embed_changes_during_listing() {
    assert_test_only_embed_invalidates_warm_hit("app/app_test.go", "package app");
}

#[test]
fn warm_hit_rejects_stale_pass_when_external_test_only_embed_changes_during_listing() {
    assert_test_only_embed_invalidates_warm_hit("app/ext_test.go", "package app_test");
}

fn assert_test_only_embed_invalidates_warm_hit(file: &str, package: &str) {
    let test = format!(
        "{package}\nimport (\n\t\"embed\"\n\t\"io/fs\"\n\t\"testing\"\n)\n//go:embed testdata\nvar Data embed.FS\nfunc TestOnlyEmbed(t *testing.T) {{\n\tif _, err := fs.Stat(Data, \"testdata/generated/extra.txt\"); err == nil {{\n\t\tt.Fatal(\"unexpected test-only embedded file\")\n\t}}\n}}\n"
    );
    let files = [
        ROOT,
        (".gitignore", "app/testdata/generated/\n"),
        ("app/testdata/base.txt", "ok\n"),
        // Production file has NO embeds at all.
        ("app/app.go", "package app\n"),
        (file, &test),
    ];
    // Include every Git-visible file in scope (so `has_omitted_under` is false) while leaving
    // Git-ignored `app/testdata/generated/` outside the ordinary boundary globs.
    let keys = "[boundary.app]\npaths = ['app/*.go', 'app/testdata/base.txt', 'go.mod', '.fastgate/**']\n[target.go]\nboundary = 'app'\npackages = ['./app']";
    let sample = module(&files, keys, PLAIN);
    fs::create_dir_all(sample.dir.path().join("app/testdata/generated")).expect("generated");
    let failing = ["TestOnlyEmbed", "unexpected test-only embedded file"];
    Armed::new(&sample, "echo boom > app/testdata/generated/extra.txt")
        .never_reuses(&sample, &failing);
}

#[test]
fn quoted_graph_only_local_replace_with_real_mvs_bump_invalidates_pass() {
    // Unpruned go 1.16 graph: app requires both lib and graph-only tools; tools is replaced via a
    // Go hex-escaped quoted path that names `../tools`, not `../x74ools`.
    let files = [
        ("dep1/go.mod", "module example.test/dep\n\ngo 1.16\n"),
        ("dep1/dep.go", "package dep\nconst Ver = \"v1.0.0\"\n"),
        ("dep2/go.mod", "module example.test/dep\n\ngo 1.16\n"),
        ("dep2/dep.go", "package dep\nconst Ver = \"v1.1.0\"\n"),
        (
            "lib/go.mod",
            "module example.test/lib\n\ngo 1.16\n\nrequire example.test/dep v1.0.0\n",
        ),
        (
            "lib/lib.go",
            "package lib\nimport \"example.test/dep\"\nfunc Ver() string { return dep.Ver }\n",
        ),
        (
            "tools/go.mod",
            "module example.test/tools\n\ngo 1.16\n\nrequire example.test/dep v1.0.0\n",
        ),
        // Decoy directory matching naive backslash stripping of `"../\x74ools"`.
        ("x74ools/go.mod", "module example.test/x74ools\n\ngo 1.16\n"),
        (
            "app/go.mod",
            "module example.test/app\n\ngo 1.16\n\nrequire (\n\texample.test/lib v0.0.0\n\texample.test/tools v0.0.0\n)\n\nreplace (\n\texample.test/lib => ../lib\n\texample.test/tools => \"../\\x74ools\"\n\texample.test/dep v1.0.0 => ../dep1\n\texample.test/dep v1.1.0 => ../dep2\n)\n",
        ),
        (
            "app/app_test.go",
            "package app\nimport (\n\t\"example.test/lib\"\n\t\"testing\"\n)\nfunc TestDep(t *testing.T) {\n\tif lib.Ver() != \"v1.0.0\" {\n\t\tt.Fatalf(\"got %s\", lib.Ver())\n\t}\n}\n",
        ),
    ];
    // Scope to everything EXCEPT `tools/**`, keeping the decoy `x74ools/**` in scope.
    let keys = "[boundary.app]\npaths = ['app/**', 'lib/**', 'dep1/**', 'dep2/**', 'x74ools/**']\n[target.go]\nboundary = 'app'\ncwd = 'app'\npackages = ['./...']";
    let sample = module(&files, keys, "GOFLAGS = ''\nGOPROXY = 'off'");

    // During lookup's `go list`, raise tools/go.mod's minimum for example.test/dep to v1.1.0.
    // Confirmation must recognize `tools/go.mod` (not decoy `x74ools/go.mod`), re-list, reject the
    // stale warm pass, and fail `TestDep` with `got v1.1.0`.
    let raised = "sed -i 's/dep v1.0.0/dep v1.1.0/' tools/go.mod";
    Armed::new(&sample, raised).never_reuses(&sample, &["TestDep", "got v1.1.0"]);
}

#[test]
fn root_module_with_readme_reuses_go_list_while_out_of_scope_tagged_go_relists() {
    let files = [
        ROOT,
        ("README.md", "# docs outside boundary\n"),
        (
            "app/app_test.go",
            "package app\nimport \"testing\"\nfunc TestApp(t *testing.T) {}\n",
        ),
    ];
    let keys = "[boundary.app]\npaths = ['app/**', 'go.mod']\n[target.go]\nboundary = 'app'\npackages = ['./app']";
    let sample = module(&files, keys, PLAIN);
    let dir = sample.dir.path();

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
    sample.write("lib/tagged.go", "//go:build ignore\n\npackage lib\n");
    commit(dir, "out of scope tagged go file");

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
