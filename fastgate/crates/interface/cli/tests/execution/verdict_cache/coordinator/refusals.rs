//! Each refusal a worker makes still holds when the coordinator decides reuse for every target at
//! once. Every run here starts as a shell starts it, with `PWD` naming its folder, and each step
//! first shows that a fully reused run starts no worker, so the coordinator is the one deciding.
//! A changed variable, Cargo config, project config or compiler runs every target fresh. An
//! untracked file or an ignored dependency store runs only the target that reads it fresh. A
//! target the decision draws for a sample runs fresh in its worker, and a sample that disagrees
//! turns that target's reuse off. An input edited after the first look at a target and before its
//! second look runs that target fresh, and so does a config file the load would now read.

use super::super::rust::{Compiler, run_targets};
use super::{
    NAMES, a_worker_ran, assert_only_ran, executions, fully_reused, ran_fresh, run_all,
    run_in_shell, workspace, workspace_with,
};
use crate::common::{Sample, assert_moved, commit, fixture, target, write, write_script};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn root(project: &Sample) -> PathBuf {
    project.dir.path().to_owned()
}

#[test]
fn a_change_every_target_sees_runs_every_target_fresh() {
    let project = workspace();
    let root = root(&project);
    let compiler = Compiler::new();
    let env = compiler.env();
    run_all(&project, &env);
    fully_reused(&project, &env);
    let every_target_moves = |env: &[(&str, &str)], part: &str| {
        let report = ran_fresh(&project, env, &NAMES);
        for name in NAMES {
            assert_moved(&report, name, part);
        }
    };

    // The targets see fastgate's whole environment, so a variable none was given still counts.
    let mut undeclared = env.to_vec();
    undeclared.push(("FIXTURE_UNDECLARED", "1"));
    every_target_moves(&undeclared, "environment");
    fully_reused(&project, &env);

    write(&root, ".cargo/config.toml", "[term]\nverbose = false\n");
    every_target_moves(&env, "tools");
    fully_reused(&project, &env);

    write(
        &root,
        ".fastgate/fastgate.yaml",
        "checks: { env: { MORE: 'yes' } }\n",
    );
    commit(&root, "a variable of every check");
    every_target_moves(&env, "settings");
    fully_reused(&project, &env);

    fs::write(&compiler.mark, "mark: two\n").unwrap();
    ran_fresh(&project, &env, &NAMES);
}

#[test]
fn a_change_one_target_sees_runs_only_that_target_fresh() {
    let [_, beta, gamma] = NAMES;
    let project = workspace_with(|name| match name {
        "gamma" => "    reads: ['web/**']\n".into(),
        _ => String::new(),
    });
    let root = root(&project);
    write(&root, "web/page.txt", "page\n");
    commit(&root, "gamma reads the web folder");
    run_all(&project, &[]);
    fully_reused(&project, &[]);

    // A file in beta's package that Git does not track yet.
    fs::write(root.join("beta/notes.txt"), "untracked\n").unwrap();
    ran_fresh(&project, &[], &[beta]);
    fully_reused(&project, &[]);

    // An ignored dependency store in gamma's reads has no proof of what it installed, so gamma
    // runs fresh, and stores no pass while the store is there.
    let store = root.join("web/node_modules/dep");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("index.js"), "module.exports = 1;\n").unwrap();
    for _ in 0..2 {
        let report = ran_fresh(&project, &[], &[gamma]);
        let why = target(&report, gamma)["cache"]["why"]
            .as_str()
            .unwrap_or_default();
        assert!(why.contains("dependency store"), "{report}");
    }
    fs::remove_dir_all(root.join("web/node_modules")).unwrap();
    fully_reused(&project, &[]);
}

#[test]
fn a_drawn_sample_runs_fresh_in_its_worker_and_a_second_disagreement_turns_reuse_off() {
    let [alpha, ..] = NAMES;
    let project = workspace();
    let root = root(&project);
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().expect("a UTF-8 path"))];
    run_all(&project, &env);
    fully_reused(&project, &env);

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
        let target = target(&sampled, name);
        assert!(target["reused"].is_null(), "{sampled}");
        assert_eq!(target["cache"]["state"], "sampled", "{sampled}");
        assert!(target["cache"]["origin"].is_string(), "{sampled}");
    }
    assert!(a_worker_ran(&sampled), "{sampled}");
    // Every sample agreed, so every pass still holds.
    fs::remove_file(&draw).unwrap();
    fully_reused(&project, &env);

    // A sample whose fresh run fails disagrees with its pass, and alpha reuses nothing after it.
    fs::write(&draw, "").unwrap();
    fs::write(root.join(".git/fail-alpha"), "").unwrap();
    let (exit, failed) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(exit, 1, "{failed}");
    assert_eq!(target(&failed, alpha)["status"], "failed", "{failed}");
    let wrong = |report: &Value, part: &str| {
        let said = report["diagnostics"].as_array().expect("diagnostics");
        let mut said = said.iter().filter(|said| said["code"] == "FG6037");
        let cause = said
            .next()
            .map_or("", |said| said["cause"].as_str().expect("a cause"));
        assert!(
            cause.contains(&format!("`{alpha}`")) && cause.contains(part),
            "{report}"
        );
        assert!(said.next().is_none(), "{report}");
    };
    wrong(&failed, "deleted every stored pass");
    fs::remove_file(&draw).unwrap();

    // The wrong pass is gone, so the red test stays red, and alpha earns a new pass once.
    let (exit, again) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(
        (exit, &target(&again, alpha)["status"]),
        (1, &"failed".into()),
        "{again}"
    );
    fs::remove_file(root.join(".git/fail-alpha")).unwrap();
    ran_fresh(&project, &env, &[alpha]);
    fully_reused(&project, &env);

    // The second wrong pass within a month turns reuse off for alpha.
    fs::write(&draw, "").unwrap();
    fs::write(root.join(".git/fail-alpha"), "").unwrap();
    let (exit, failed) = run_in_shell(&project, &["--no-fail-fast"], &env);
    assert_eq!(exit, 1, "{failed}");
    wrong(&failed, "reuses no pass for 30 days");
    fs::remove_file(&draw).unwrap();
    fs::remove_file(root.join(".git/fail-alpha")).unwrap();
    ran_fresh(&project, &env, &[alpha]);
    let after = ran_fresh(&project, &env, &[alpha]);
    let why = target(&after, alpha)["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("reuses none for 30 days"), "{after}");
}

/// A `PATH` whose `cargo`, once `arm` in `tools` exists, runs `edit` the first time a target with
/// `FIXTURE_ROLE: edits` asks it for metadata. Only beta has that role and gets its own answer,
/// so `edit` runs during the coordinator's first look at beta: after its first look at a target
/// named before beta, and before its second look at any target.
pub(super) fn editing_cargo(tools: &Path, edit: &str) -> String {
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

pub(super) fn beta_edits(name: &str) -> String {
    match name {
        "beta" => "    env: { FIXTURE_ROLE: edits }\n".into(),
        _ => String::new(),
    }
}

/// Primes `project` run through `path`, then arms its `cargo` in `tools` and runs every target once
/// more. Returns that run's report and the targets that ran a case in it.
fn armed_run(project: &Sample, tools: &Path, path: &str) -> (Value, Vec<String>) {
    let (exit, report, ran) = armed(project, tools, path);
    assert_eq!(exit, 0, "{report}");
    (report, ran)
}

/// The exit of a run while `tools` is armed, its report and the cases that ran.
fn armed(project: &Sample, tools: &Path, path: &str) -> (i32, Value, Vec<String>) {
    let env = [("PATH", path)];
    run_all(project, &env);
    fully_reused(project, &env);
    let arm = tools.join("arm");
    fs::write(&arm, "").unwrap();
    let before = executions(project).len();
    let (exit, report) = run_in_shell(project, &[], &env);
    assert!(
        tools.join("arm.fired").exists(),
        "the edit never ran: {report}"
    );
    (exit, report, executions(project)[before..].to_vec())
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
    let [alpha, _, gamma] = NAMES;
    assert_only_ran(&report, &ran, &[alpha, gamma]);
}

/// The worker reads the config again, finds another one than the looks rest on, and starts nothing.
/// So no pass answers for settings that nobody looked at.
#[test]
fn a_config_file_made_between_the_two_looks_answers_no_check_from_a_pass() {
    let project = workspace_with(beta_edits);
    let root = root(&project);
    let tools = tempfile::tempdir().unwrap();
    // Git leaves the folder of the checkout's own settings out, so no snapshot sees a new file there:
    // only reading the config again finds it.
    let ignored = "/target\nnode_modules/\n/.fastgate/local/\n";
    write(&root, ".gitignore", ignored);
    commit(&root, "the checkout's own settings");
    let local = root.join(".fastgate/local");
    let local = local.display();
    let edit = format!(
        "mkdir -p '{local}'\nprintf 'checks: {{ limit: 5m }}\\n' > '{local}/fastgate.yaml'"
    );
    let path = editing_cargo(tools.path(), &edit);
    let (exit, report, ran) = armed(&project, tools.path(), &path);
    assert_eq!(exit, 3, "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "FG6024", "{report}");
    assert!(ran.is_empty(), "{ran:?} {report}");
    assert_eq!(report["verdict"]["targets"]["reused"], 0, "{report}");
    let (exit, report) = run_in_shell(&project, &[], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{report}");
}

#[test]
fn a_compiler_wrapper_that_changes_during_a_multi_target_run_stores_no_pass() {
    let [_, beta, _] = NAMES;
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
    commit(&root, "beta mutates toolchain mark");

    let compiler = Compiler::new();
    let env = compiler.env();
    let first = run_all(&project, &env);
    let why = target(&first, beta)["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // Restoring the pre-run compiler report must not reuse beta because its pass was never stored.
    // Beta runs alone: alpha and gamma may have stored passes under `mark: one` if their case ended
    // before beta moved the mark, and beta moving it again would then rightly refuse their reuse.
    fs::write(&compiler.mark, "mark: one\n").unwrap();
    let before = executions(&project).len();
    let shell = [("PWD", root.to_str().expect("a UTF-8 fixture path"))];
    let (exit, second) = run_targets(&project, &[], &[beta], &[env.as_slice(), &shell].concat());
    assert_eq!(exit, 0, "{second}");
    let ran = executions(&project)[before..].to_vec();
    assert!(ran.iter().any(|name| name == beta), "{ran:?} {second}");
    assert!(target(&second, beta)["reused"].is_null(), "{second}");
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
    write_script(
        &rustc,
        &format!(
            "#!/bin/sh\nM=\"$FIXTURE_TOOLCHAIN_MARK\"\n\
             if [ \"$1\" = -vV ]; then rustc -vV; cat \"$M\"; \
             if mv '{a}' '{a}.fired' 2>/dev/null; then printf 'mark: two\\n' > \"$M\"; fi; \
             exit 0; fi\n\
             if grep -q two \"$M\"; then exec rustc --cfg two \"$@\"; fi\n\
             exec rustc \"$@\"\n",
            a = arm.display()
        ),
    );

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
    commit(&root, "alpha aba");

    let env = [
        ("RUSTC", rustc.to_str().unwrap()),
        ("FIXTURE_TOOLCHAIN_MARK", mark.to_str().unwrap()),
    ];
    assert_switch_stored_no_pass(&project, tools.path(), &env, "mark: one");
}

/// Runs the workspace with `env`, whose compiler switches once the coordinator has asked it what
/// it is, and is back to `compiler` at the end. Checks that `alpha` stored no pass, so the next
/// run, built by `compiler`, runs fresh and fails.
fn assert_switch_stored_no_pass(
    project: &Sample,
    tools: &Path,
    env: &[(&str, &str)],
    compiler: &str,
) {
    let [alpha, ..] = NAMES;
    let (exit, first) = run_in_shell(project, &["--no-fail-fast"], env);
    assert_eq!(exit, 0, "{first}");
    assert!(tools.join("arm.fired").exists(), "{first}");
    let why = target(&first, alpha)["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // Drop Cargo's compiled artifact so a fresh run must compile under `compiler` (which fails).
    let _ = fs::remove_dir_all(project.dir.path().join("target"));
    let (exit, second) = run_in_shell(project, &["--no-fail-fast"], env);
    assert_eq!(
        exit, 1,
        "rerun under {compiler} must fail, not reuse: {second}"
    );
    assert!(target(&second, alpha)["reused"].is_null(), "{second}");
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
    write_script(
        &proxy,
        &format!(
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
    );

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
    commit(&root, "alpha proxy aba");

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{orig_path}", tools.path().display());
    let env = [("PATH", path.as_str())];
    assert_switch_stored_no_pass(&project, tools.path(), &env, "1.100.1");
}

fn which_real(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    fastgate_base::executable::candidates(Path::new("."), &path, name)
        .find(|p| fastgate_base::executable::is_executable(p))
        .expect("executable on PATH")
}
