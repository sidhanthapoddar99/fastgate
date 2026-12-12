//! Each refusal a worker makes still holds when the coordinator decides reuse for every target at
//! once. Every run here starts as a shell starts it, with `PWD` naming its folder, and each step
//! first shows that a fully reused run starts no worker, so the coordinator is the one deciding.
//! A changed variable, Cargo config, project config or compiler runs every target fresh. An
//! untracked file or an ignored dependency store runs only the target that reads it fresh. A
//! target the decision draws for a sample runs fresh in its worker, and a sample that disagrees
//! turns that target's reuse off. An input edited after the first look at a target and before its
//! second look runs that target fresh, and so does a config file the load would now read.

use super::{
    NAMES, Project, a_worker_ran, executions, fully_reused, reused_unless_sampled, row, run_all,
    run_in_shell, workspace, workspace_with,
};
use crate::common::{self, fixture};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Checks that the coordinator decides reuse for every target run with `env`: a run that reuses
/// them all starts no worker.
fn decided_by_the_coordinator(project: &Project, env: &[(&str, &str)]) {
    let report = fully_reused(project, env);
    assert!(!a_worker_ran(&report), "{report}");
}

/// Runs every target with `env`, and checks that each of `fresh` ran its case and reused nothing
/// while each other target reused its pass, unless the decision drew it for a sample.
fn ran_fresh(project: &Project, env: &[(&str, &str)], fresh: &[&str]) -> Value {
    let before = executions(project).len();
    let report = run_all(project, env);
    let ran = executions(project)[before..].to_vec();
    for name in fresh {
        assert!(
            ran.iter().any(|ran| ran == name),
            "{name}: {ran:?} {report}"
        );
        assert!(row(&report, name)["reused"].is_null(), "{name}: {report}");
    }
    let others: Vec<&str> = NAMES.into_iter().filter(|n| !fresh.contains(n)).collect();
    reused_unless_sampled(&report, &others, &ran);
    report
}

fn root(project: &Project) -> PathBuf {
    project.sample.dir.path().to_owned()
}

/// A compiler whose version report the test can change, as a toolchain update would.
struct Compiler {
    _folder: tempfile::TempDir,
    rustc: String,
    mark: String,
}

impl Compiler {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("mark");
        fs::write(&mark, "mark: one\n").unwrap();
        let rustc = folder.path().join("rustc");
        fs::write(
            &rustc,
            "#!/bin/sh\nif [ \"$1\" = -vV ]; then rustc -vV; cat \"$FIXTURE_TOOLCHAIN_MARK\"; \
             exit 0; fi\nexec rustc \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&rustc, fs::Permissions::from_mode(0o700)).unwrap();
        let text = |path: PathBuf| path.to_str().expect("a UTF-8 path").to_owned();
        Self {
            _folder: folder,
            rustc: text(rustc),
            mark: text(mark),
        }
    }

    /// The variables that make a run build with this compiler.
    fn env(&self) -> [(&str, &str); 2] {
        [
            ("RUSTC", self.rustc.as_str()),
            ("FIXTURE_TOOLCHAIN_MARK", self.mark.as_str()),
        ]
    }
}

#[test]
fn a_change_every_target_sees_runs_every_target_fresh() {
    let project = workspace();
    let root = root(&project);
    let compiler = Compiler::new();
    let env = compiler.env();
    run_all(&project, &env);
    decided_by_the_coordinator(&project, &env);

    // The targets see fastgate's whole environment, so a variable none was given still counts.
    let mut undeclared = env.to_vec();
    undeclared.push(("FIXTURE_UNDECLARED", "1"));
    ran_fresh(&project, &undeclared, &NAMES);
    decided_by_the_coordinator(&project, &env);

    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(root.join(".cargo/config.toml"), "[term]\nverbose = false\n").unwrap();
    ran_fresh(&project, &env, &NAMES);
    decided_by_the_coordinator(&project, &env);

    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}# edited\n")).unwrap();
    ran_fresh(&project, &env, &NAMES);
    decided_by_the_coordinator(&project, &env);

    fs::write(&compiler.mark, "mark: two\n").unwrap();
    ran_fresh(&project, &env, &NAMES);
}

#[test]
fn a_change_one_target_sees_runs_only_that_target_fresh() {
    let project = workspace_with(|name| match name {
        "gamma" => "reads = ['web/**']\n".into(),
        _ => String::new(),
    });
    let root = root(&project);
    fs::create_dir(root.join("web")).unwrap();
    fs::write(root.join("web/page.txt"), "page\n").unwrap();
    common::git(&root, &["add", "-A"]);
    common::git(&root, &["commit", "-qm", "gamma reads the web folder"]);
    run_all(&project, &[]);
    decided_by_the_coordinator(&project, &[]);

    // A file in beta's package that Git does not track yet.
    fs::write(root.join("beta/notes.txt"), "untracked\n").unwrap();
    ran_fresh(&project, &[], &["beta"]);
    decided_by_the_coordinator(&project, &[]);

    // An ignored dependency store in gamma's reads has no proof of what it installed, so gamma
    // runs fresh, and stores no pass while the store is there.
    let store = root.join("web/node_modules/dep");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("index.js"), "module.exports = 1;\n").unwrap();
    for _ in 0..2 {
        let report = ran_fresh(&project, &[], &["gamma"]);
        let why = row(&report, "gamma")["cache"]["why"]
            .as_str()
            .unwrap_or_default();
        assert!(why.contains("dependency store"), "{report}");
    }
    fs::remove_dir_all(root.join("web/node_modules")).unwrap();
    decided_by_the_coordinator(&project, &[]);
}

#[test]
fn a_drawn_sample_runs_fresh_in_its_worker_and_a_disagreement_turns_reuse_off() {
    let project = workspace();
    let root = root(&project);
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().expect("a UTF-8 path"))];
    run_all(&project, &env);
    decided_by_the_coordinator(&project, &env);

    // The decision draws every match, and each drawn target runs fresh in its own worker.
    fs::write(&draw, "").unwrap();
    let before = executions(&project).len();
    let sampled = run_all(&project, &env);
    let ran = executions(&project)[before..].to_vec();
    for name in NAMES {
        assert!(
            ran.iter().any(|ran| ran == name),
            "{name}: {ran:?} {sampled}"
        );
        let target = row(&sampled, name);
        assert!(target["reused"].is_null(), "{sampled}");
        assert_eq!(target["cache"]["state"], "sampled", "{sampled}");
        assert!(target["cache"]["origin"].is_string(), "{sampled}");
    }
    assert!(a_worker_ran(&sampled), "{sampled}");
    // Every sample agreed, so every pass still holds.
    fs::remove_file(&draw).unwrap();
    decided_by_the_coordinator(&project, &env);

    // A sample whose fresh run fails disagrees with its pass, and alpha reuses nothing after it.
    fs::write(&draw, "").unwrap();
    fs::write(root.join(".git/fail-alpha"), "").unwrap();
    let (exit, failed) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(exit, 1, "{failed}");
    assert_eq!(row(&failed, "alpha")["status"], "failed", "{failed}");
    fs::remove_file(&draw).unwrap();
    fs::remove_file(root.join(".git/fail-alpha")).unwrap();
    let after = ran_fresh(&project, &env, &["alpha"]);
    let why = row(&after, "alpha")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("disabled"), "{after}");
}

/// A `PATH` whose `cargo`, once `arm` in `tools` exists, runs `edit` the first time a target with
/// `FIXTURE_ROLE = 'edits'` asks it for metadata. Only beta has that role and gets its own answer,
/// so `edit` runs during the coordinator's first look at beta: after its first look at a target
/// named before beta, and before its second look at any target.
fn editing_cargo(tools: &Path, edit: &str) -> String {
    let arm = tools.join("arm");
    let arm = arm.display();
    fixture::cargo_shim(
        tools,
        &format!(
            "if [ \"${{FIXTURE_ROLE-}}\" = edits ] && [ \"$1\" = metadata ] \
             && mv '{arm}' '{arm}.fired' 2>/dev/null; then\n{edit}\nfi"
        ),
    )
}

fn beta_edits(name: &str) -> String {
    match name {
        "beta" => "env = { FIXTURE_ROLE = 'edits' }\n".into(),
        _ => String::new(),
    }
}

/// Primes `project` run through `path`, then arms its `cargo` in `tools` and runs every target once
/// more. Returns that run's report and the targets that ran a case in it.
fn armed_run(project: &Project, tools: &Path, path: &str) -> (Value, Vec<String>) {
    let env = [("PATH", path)];
    run_all(project, &env);
    decided_by_the_coordinator(project, &env);
    let arm = tools.join("arm");
    fs::write(&arm, "").unwrap();
    let before = executions(project).len();
    let report = run_all(project, &env);
    assert!(
        tools.join("arm.fired").exists(),
        "the edit never ran: {report}"
    );
    (report, executions(project)[before..].to_vec())
}

#[test]
fn an_input_edited_between_the_two_looks_runs_fresh() {
    let project = workspace_with(beta_edits);
    let root = root(&project);
    let tools = tempfile::tempdir().unwrap();
    // Alpha and gamma are edited, so whichever is looked at before beta matched its pass on its
    // first look, and only its second look can see the edit.
    let edit = ["alpha", "gamma"]
        .map(|name| {
            let source = root.join(name).join("src/lib.rs");
            format!("printf '// edited\\n' >> '{}'", source.display())
        })
        .join("\n");
    let path = editing_cargo(tools.path(), &edit);
    let (report, ran) = armed_run(&project, tools.path(), &path);
    for name in ["alpha", "gamma"] {
        assert!(
            ran.iter().any(|ran| ran == name),
            "{name}: {ran:?} {report}"
        );
        assert!(row(&report, name)["reused"].is_null(), "{name}: {report}");
    }
    reused_unless_sampled(&report, &["beta"], &ran);
}

#[test]
fn a_config_file_made_between_the_two_looks_runs_every_target_fresh() {
    let project = workspace_with(beta_edits);
    let root = root(&project);
    let tools = tempfile::tempdir().unwrap();
    // The config includes files from a folder outside the checkout, so a new match there is a
    // file the load now reads that neither a snapshot nor the listing ever sees: only reading
    // the config again finds it.
    let parts = tools.path().join("parts");
    fs::create_dir(&parts).unwrap();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    let include = format!("[project]\ninclude = ['{}/*.toml']\n", parts.display());
    fs::write(&config, format!("{include}{text}")).unwrap();
    common::git(&root, &["add", "-A"]);
    common::git(&root, &["commit", "-qm", "the config includes parts"]);
    let part = parts.join("extra.toml");
    let edit = format!("printf '# made during lookup\\n' > '{}'", part.display());
    let path = editing_cargo(tools.path(), &edit);
    let (report, ran) = armed_run(&project, tools.path(), &path);
    for name in NAMES {
        assert!(
            ran.iter().any(|ran| ran == name),
            "{name}: {ran:?} {report}"
        );
        assert!(row(&report, name)["reused"].is_null(), "{name}: {report}");
    }
}

#[test]
fn a_compiler_wrapper_that_changes_during_a_multi_target_run_stores_no_pass() {
    let project = workspace();
    let root = root(&project);
    let beta_src = root.join("beta/src/lib.rs");
    let original = fs::read_to_string(&beta_src).unwrap();
    fs::write(
        &beta_src,
        format!(
            "{original}\n#[test]\nfn moves_toolchain() {{\n    \
             std::fs::write(std::env::var(\"FIXTURE_TOOLCHAIN_MARK\").unwrap(), \"mark: moved\\n\").unwrap();\n}}\n"
        ),
    )
    .unwrap();
    common::git(&root, &["add", "-A"]);
    common::git(&root, &["commit", "-qm", "beta mutates toolchain mark"]);

    let compiler = Compiler::new();
    let env = compiler.env();
    let first = run_all(&project, &env);
    let why = row(&first, "beta")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // Restoring the pre-run compiler report must not reuse beta because its pass was never stored.
    fs::write(&compiler.mark, "mark: one\n").unwrap();
    let before = executions(&project).len();
    let second = run_all(&project, &env);
    let ran = executions(&project)[before..].to_vec();
    assert!(ran.iter().any(|name| name == "beta"), "{ran:?} {second}");
    assert!(row(&second, "beta")["reused"].is_null(), "{second}");
}

/// Compiler wrapper ABA: coordinator probes `mark: one`, wrapper immediately flips to `mark: two`
/// before workers start and compiles with `--cfg two`, then the test flips back to `mark: one`.
/// Because workers ask `rustc -vV` themselves before and after, `alpha` sees `two != one`, stores
/// no pass, and a rerun under `mark: one` runs fresh and fails rather than reusing a false pass.
#[test]
fn a_rustc_wrapper_aba_switch_between_coordinator_and_worker_stores_no_pass() {
    let project = workspace();
    let root = root(&project);
    let tools = tempfile::tempdir().unwrap();
    let mark = tools.path().join("mark");
    let arm = tools.path().join("arm");
    let rustc = tools.path().join("rustc");
    fs::write(&mark, "mark: one\n").unwrap();
    fs::write(&arm, "").unwrap();
    fs::write(
        &rustc,
        format!(
            "#!/bin/sh\nM=\"$FIXTURE_TOOLCHAIN_MARK\"\n\
             if [ \"$1\" = -vV ]; then rustc -vV; cat \"$M\"; \
             if mv '{a}' '{a}.fired' 2>/dev/null; then printf 'mark: two\\n' > \"$M\"; fi; \
             exit 0; fi\n\
             if grep -q two \"$M\"; then exec rustc --cfg two \"$@\"; fi\n\
             exec rustc \"$@\"\n",
            a = arm.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&rustc, fs::Permissions::from_mode(0o700)).unwrap();

    let alpha_src = root.join("alpha/src/lib.rs");
    let original = fs::read_to_string(&alpha_src).unwrap();
    fs::write(
        &alpha_src,
        format!(
            "{original}\n#[test]\nfn aba() {{\n    \
             std::fs::write(std::env::var(\"FIXTURE_TOOLCHAIN_MARK\").unwrap(), \"mark: one\\n\").unwrap();\n    \
             assert!(cfg!(two), \"built by compiler one\");\n}}\n"
        ),
    )
    .unwrap();
    common::git(&root, &["add", "-A"]);
    common::git(&root, &["commit", "-qm", "alpha aba"]);

    let env = [
        ("RUSTC", rustc.to_str().unwrap()),
        ("FIXTURE_TOOLCHAIN_MARK", mark.to_str().unwrap()),
    ];
    let (exit, first) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(exit, 0, "{first}");
    assert!(tools.path().join("arm.fired").exists(), "{first}");
    let why = row(&first, "alpha")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // Drop Cargo's compiled artifact so a fresh run must compile under `mark: one` (which fails).
    let _ = fs::remove_dir_all(root.join("target"));
    let (exit2, second) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(
        exit2, 1,
        "rerun under mark: one must fail, not reuse: {second}"
    );
    assert!(row(&second, "alpha")["reused"].is_null(), "{second}");
}

/// PATH-resolved rustup-style proxy ABA: the proxy binary's file identity never changes, only the
/// `settings.toml` default toolchain it reads switches `1.100.1 -> 1.99.1 -> 1.100.1` across
/// coordinator lookup, worker build, and test execution. Workers must probe `rustc -vV` themselves
/// so the mismatched build is never stored under `1.100.1`.
#[test]
fn a_path_rustc_proxy_aba_switch_between_coordinator_and_worker_stores_no_pass() {
    let project = workspace();
    let root = root(&project);
    let tools = tempfile::tempdir().unwrap();
    let settings = tools.path().join("settings.toml");
    let arm = tools.path().join("arm");
    let real_rustc = which_real("rustc");
    fs::write(&settings, "default_toolchain = \"1.100.1\"\n").unwrap();
    fs::write(&arm, "").unwrap();
    let proxy = tools.path().join("rustc");
    fs::write(
        &proxy,
        format!(
            "#!/bin/sh\n\
             S='{s}'\n\
             if [ \"$1\" = -vV ] || [ \"$1\" = -V ]; then\n\
               '{real}' \"$@\"\n\
               grep default_toolchain \"$S\"\n\
               if [ \"$1\" = -vV ] && mv '{a}' '{a}.fired' 2>/dev/null; then\n\
                 printf 'default_toolchain = \"1.99.1\"\\n' > \"$S\"\n\
               fi\n\
               exit 0\n\
             fi\n\
             exec '{real}' \"$@\"\n",
            s = settings.display(),
            real = real_rustc.display(),
            a = arm.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&proxy, fs::Permissions::from_mode(0o700)).unwrap();

    fs::write(
        root.join("alpha/build.rs"),
        "fn main() {\n\
            println!(\"cargo:rustc-check-cfg=cfg(old)\");\n\
            let o = std::process::Command::new(std::env::var(\"RUSTC\").unwrap()).arg(\"-V\").output().unwrap();\n\
            if String::from_utf8_lossy(&o.stdout).contains(\"1.99.1\") { println!(\"cargo:rustc-cfg=old\"); }\n\
         }\n",
    )
    .unwrap();
    let alpha_src = root.join("alpha/src/lib.rs");
    let original = fs::read_to_string(&alpha_src).unwrap();
    fs::write(
        &alpha_src,
        format!(
            "{original}\n#[test]\nfn proxy_aba() {{\n    \
             std::fs::write(\"{}\", \"default_toolchain = \\\"1.100.1\\\"\\n\").unwrap();\n    \
             assert!(cfg!(old), \"built by 1.100.1\");\n}}\n",
            settings.display()
        ),
    )
    .unwrap();
    common::git(&root, &["add", "-A"]);
    common::git(&root, &["commit", "-qm", "alpha proxy aba"]);

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{orig_path}", tools.path().display());
    let env = [("PATH", path.as_str())];
    let (exit, first) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(exit, 0, "{first}");
    assert!(tools.path().join("arm.fired").exists(), "{first}");
    let why = row(&first, "alpha")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // Drop Cargo's compiled artifact so a fresh run must compile under `1.100.1` (which fails).
    let _ = fs::remove_dir_all(root.join("target"));
    let (exit2, second) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(
        exit2, 1,
        "rerun under 1.100.1 must fail, not reuse: {second}"
    );
    assert!(row(&second, "alpha")["reused"].is_null(), "{second}");
}

fn which_real(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    fastgate_base::executable::candidates(Path::new("."), &path, name)
        .find(|p| fastgate_base::executable::is_executable(p))
        .expect("executable on PATH")
}
