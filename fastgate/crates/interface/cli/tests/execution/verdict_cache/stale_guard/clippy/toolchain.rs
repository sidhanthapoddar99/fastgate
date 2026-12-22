//! The Rust a project pins in its toolchain file builds its tests, whatever the shell chose, unless
//! the project's own config names another. Clippy always runs from the file's.

use super::shared::{LINT, RUST, TESTS, outside_checked, workspace};
use super::{host_rustup_home, run_native_json_in};
use crate::common::{self, RUN_MEMORY, Sample};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const OTHER: &str = "1.99.9";

/// A rustup home with the sample's pinned toolchain and one named `other`, the same compiler under
/// another release.
fn two_toolchains() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let host = Path::new(&host_rustup_home()).to_owned();
    let pinned = fs::read_dir(host.join("toolchains"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("1.100.1-")
        })
        .expect("the pinned toolchain is installed");
    let toolchains = home.path().join("toolchains");
    let bin = toolchains.join("other/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink(&pinned, toolchains.join(pinned.file_name().unwrap())).unwrap();
    symlink(pinned.join("lib"), toolchains.join("other/lib")).unwrap();
    for program in ["cargo", "rustdoc"] {
        symlink(pinned.join("bin").join(program), bin.join(program)).unwrap();
    }
    let real = pinned.join("bin/rustc");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = -vV ]; then '{real}' -vV | sed 's/1\\.100\\.1/{OTHER}/'; else exec '{real}' \"$@\"; fi\n",
        real = real.display()
    );
    fs::write(bin.join("rustc"), script).unwrap();
    fs::set_permissions(bin.join("rustc"), fs::Permissions::from_mode(0o755)).unwrap();
    home
}

/// A shell with the toolchains of `rustup` that chose `chosen`.
fn shell<'a>(rustup: &'a Path, chosen: &'a str) -> [(&'a str, &'a str); 3] {
    [
        RUN_MEMORY,
        ("RUSTUP_HOME", rustup.to_str().unwrap()),
        ("RUSTUP_TOOLCHAIN", chosen),
    ]
}

fn run(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> Value {
    let (rc, doc) = run_native_json_in(sample, sample.dir.path(), args, env);
    assert_eq!(rc, 0, "{doc}");
    doc
}

/// What the document says of a compiler that is not the pinned one.
fn told(doc: &Value) -> Vec<&str> {
    let all = doc["diagnostics"].as_array().unwrap().iter();
    let ours = all.filter(|one| one["code"] == "FG6045");
    ours.map(|one| one["cause"].as_str().unwrap()).collect()
}

/// The one warning of `doc`, which names both releases and `chose`, what chose the other one.
fn set_aside(doc: &Value, chose: &str) {
    let told = told(doc);
    assert_eq!(told.len(), 1, "{doc}");
    for part in [OTHER, "1.100.1", "rust-toolchain.toml", chose] {
        assert!(told[0].contains(part), "{part}: {told:?}");
    }
}

/// Two compilers in one folder compile every outside crate twice, and each run of one makes the
/// other start over. A toolchain the target's own `env` names is the project's choice, so nothing
/// warns of it.
#[test]
fn clippy_leaves_the_folder_of_tests_that_another_compiler_builds() {
    let rust = format!("{RUST}env = {{ RUSTUP_TOOLCHAIN = \"other\" }}\n");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    let env = shell(rustup.path(), "1.100.1");
    for _ in 0..2 {
        assert!(told(&run(&sample, &TESTS, &env)).is_empty());
        run(&sample, &LINT, &env);
        assert_eq!(outside_checked(&sample), (0, 1));
    }
}

/// The pinned compiler builds, so its pass answers in every shell that names one, and Clippy shares
/// its folder. A shell that names none gives the tests another environment, so it has its own pass.
#[test]
fn the_pinned_compiler_wins_over_the_shells() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let (other, pinned) = (
        shell(rustup.path(), "other"),
        shell(rustup.path(), "1.100.1"),
    );
    let unnamed = shell(rustup.path(), "");
    let unit = ["run", "unit"];
    let doc = run(&sample, &unit, &other);
    set_aside(&doc, "`RUSTUP_TOOLCHAIN=other`");
    let line = "env = { RUSTUP_TOOLCHAIN = \"other\" }";
    assert!(told(&doc)[0].contains(line), "{doc}");
    for (env, reused, warns) in [
        (&other, true, true),
        (&pinned, true, false),
        (&unnamed, false, false),
        (&unnamed, true, false),
    ] {
        let doc = run(&sample, &unit, env);
        assert_eq!(doc["targets"][0]["reused"].is_object(), reused, "{doc}");
        assert_eq!(!told(&doc).is_empty(), warns, "{doc}");
    }
    run(&sample, &LINT, &other);
    assert_eq!(outside_checked(&sample), (1, 0));
}

/// A test can start Cargo in a folder of its own, such as a temporary one, where no toolchain file is
/// found and rustup takes the machine's default. A shell that names a toolchain spares it that, and it
/// is the pinned one there too.
#[test]
fn the_pinned_compiler_answers_outside_the_checkout_too() {
    let command = "[target.outside]\nboundary = \"sources\"\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"cd / && rustc -vV | grep -q '^release: 1.100.1$'\"]\n";
    let rust = format!("{RUST}{command}");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    let default = "version = \"12\"\ndefault_toolchain = \"other\"\n[overrides]\n";
    fs::write(rustup.path().join("settings.toml"), default).unwrap();
    for chosen in ["1.100.1", "other"] {
        let env = shell(rustup.path(), chosen);
        run(&sample, &["run", "outside", "--no-cache"], &env);
    }
}

/// A target of `parts` starts no Cargo itself, and its Rust parts do.
#[test]
fn a_run_of_parts_names_the_compiler_it_set_aside() {
    let whole = "[target.whole]\nboundary = \"sources\"\nrunner = \"parts\"\nparts = [\"unit\"]\n";
    let rust = format!("{RUST}selection = \"opt-in\"\n{whole}");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    let doc = run(&sample, &["run", "whole"], &shell(rustup.path(), "other"));
    set_aside(&doc, "`RUSTUP_TOOLCHAIN=other`");
}

/// Rustup reads an override of a folder before the toolchain file.
#[test]
fn the_pinned_compiler_wins_over_a_rustup_override() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let folder = fs::canonicalize(sample.dir.path()).unwrap();
    let settings = format!(
        "version = \"12\"\n[overrides]\n\"{}\" = \"other\"\n",
        folder.display()
    );
    fs::write(rustup.path().join("settings.toml"), settings).unwrap();
    let env = shell(rustup.path(), "");
    set_aside(&run(&sample, &["run", "unit"], &env), "rustup override");
}

/// A version manager's programs in front of rustup's own, each of which does `first` before it hands
/// over: their folder, the search path that has it first, and the Cargo home rustup's own are in.
fn shims(first: &str) -> (tempfile::TempDir, String, String) {
    let shims = tempfile::tempdir().unwrap();
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let home = home.unwrap_or_else(|| std::env::home_dir().unwrap().join(".cargo"));
    for program in ["cargo", "rustc", "rustdoc"] {
        let (shim, real) = (shims.path().join(program), home.join("bin").join(program));
        let script = format!("#!/bin/sh\n{first} exec '{}' \"$@\"\n", real.display());
        fs::write(&shim, script).unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let search = std::env::var_os("PATH").unwrap();
    let entries = std::iter::once(shims.path().to_owned()).chain(std::env::split_paths(&search));
    let search = std::env::join_paths(entries).unwrap();
    let home = home.into_os_string().into_string().unwrap();
    (shims, search.into_string().unwrap(), home)
}

/// A version manager's shim sets the toolchain itself, whatever variable it is given.
#[test]
fn the_pinned_compiler_wins_over_a_version_managers_shim() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let (shims, search, home) = shims("RUSTUP_TOOLCHAIN=other");
    let mut env = shell(rustup.path(), "").to_vec();
    env.extend([("PATH", search.as_str()), ("CARGO_HOME", home.as_str())]);
    let doc = run(&sample, &["run", "unit"], &env);
    set_aside(&doc, shims.path().join("rustc").to_str().unwrap());
}

/// The words of a shim that keeps each call in `log` and hands a compiler that says `OTHER` to Cargo,
/// but fails fastgate's own question when `when` holds. A shim that stalls takes the same way.
fn failing(log: &Path, when: &str) -> String {
    format!(
        "echo \"$0\" >> '{}'; if [ \"$1$RUSTUP_AUTO_INSTALL\" = -vV0 ] && {when}; then exit 1; fi; RUSTUP_TOOLCHAIN=other",
        log.display()
    )
}

/// Whether `log` names a call of the shim for Cargo itself.
fn started_cargo(log: &Path) -> bool {
    let calls = fs::read_to_string(log).unwrap();
    assert!(calls.contains("/rustc\n"), "{calls}");
    calls.lines().any(|call| call.ends_with("/cargo"))
}

/// A shim that does not say what it starts can still start another release for Cargo, so the pinned
/// one takes its place.
#[test]
fn the_pinned_compiler_wins_over_a_shim_that_does_not_say_what_it_starts() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let log = rustup.path().join("log");
    let (_shims, search, home) = shims(&failing(&log, "[ -z \"$RUSTUP_TOOLCHAIN\" ]"));
    let mut env = shell(rustup.path(), "").to_vec();
    env.extend([("PATH", search.as_str()), ("CARGO_HOME", home.as_str())]);
    let doc = run(&sample, &TESTS, &env);
    assert!(told(&doc).is_empty(), "{doc}");
    assert!(!started_cargo(&log), "{doc}");
}

/// A shim that fails once does not say that the pinned release is missing, and it starts the other
/// one for Cargo.
#[test]
fn a_shim_that_fails_once_is_not_taken_for_a_missing_release() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let (log, failed) = (rustup.path().join("log"), rustup.path().join("failed"));
    let when = format!(
        "[ -n \"$RUSTUP_TOOLCHAIN\" ] && mkdir '{}' 2>/dev/null",
        failed.display()
    );
    let (shims, search, home) = shims(&failing(&log, &when));
    let mut env = shell(rustup.path(), "").to_vec();
    env.extend([("PATH", search.as_str()), ("CARGO_HOME", home.as_str())]);
    let doc = run(&sample, &TESTS, &env);
    assert!(failed.is_dir(), "the shim failed once: {doc}");
    set_aside(&doc, shims.path().join("rustc").to_str().unwrap());
    assert!(!started_cargo(&log), "{doc}");
}

/// Where rustup's own programs are not to be found, the shim stays, and a green result must not look
/// like one of the pinned release.
#[test]
fn a_run_says_that_its_compiler_is_not_known() {
    let command = format!(
        "{}command = [\"cargo\", \"test\", \"--offline\"]\n",
        RUST.replace("\"rust\"", "\"command\"")
    );
    for rust in [RUST, &command] {
        let (sample, rustup) = (workspace(true, rust, &[""]), two_toolchains());
        let log = rustup.path().join("log");
        // Cargo gets an answer from the shim, and fastgate does not.
        let (_shims, search, _) = shims(&failing(&log, "! ps -o comm= -p $PPID | grep -q cargo"));
        let search = std::env::split_paths(&search).filter(|bin| !bin.join("rustup").exists());
        let search = std::env::join_paths(search).unwrap();
        let mut env = shell(rustup.path(), "").to_vec();
        let home = rustup.path().join("cargo-home");
        env.push(("PATH", search.to_str().unwrap()));
        env.push(("CARGO_HOME", home.to_str().unwrap()));
        let doc = run(&sample, &TESTS, &env);
        assert!(started_cargo(&log), "{doc}");
        let told = told(&doc);
        assert_eq!(told.len(), 1, "{doc}");
        for part in ["not known", "`unit`", "pins 1.100.1"] {
            assert!(told[0].contains(part), "{part}: {told:?}");
        }
    }
}

/// Only the words of a `wrap` can say which Rust it starts, and the variables that fastgate sets do
/// not reach past it. So no result may say that the pinned one ran.
#[test]
fn a_wrap_that_names_another_compiler_is_told() {
    let rust = format!("{RUST}wrap = [\"env\", \"RUSTUP_TOOLCHAIN=other\"]\n");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    for chosen in ["", "other"] {
        let doc = run(&sample, &["run", "unit"], &shell(rustup.path(), chosen));
        let told = told(&doc);
        assert_eq!(told.len(), 1, "{doc}");
        for part in ["the `wrap` of `unit` names Rust other", "pins 1.100.1"] {
            assert!(told[0].contains(part), "{part}: {told:?}");
        }
    }
}

/// `mise exec --` mostly gives the pinned release, so it says something only in a shell that chose
/// another one.
#[test]
fn a_wrap_that_names_no_compiler_is_told_only_when_the_shell_chose_another() {
    let wrap = "wrap = [\"env\", \"OF_A_TEST=1\"]\n";
    let plain = RUST.replace("target.unit", "target.plain");
    let rust = format!("{RUST}{wrap}{plain}");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    let unit = ["run", "unit"];
    let doc = run(&sample, &unit, &shell(rustup.path(), ""));
    assert!(told(&doc).is_empty(), "{doc}");
    let env = shell(rustup.path(), "other");
    let doc = run(&sample, &unit, &env);
    let not_known = "not known which Rust builds `unit`, because its `wrap`";
    assert_eq!(told(&doc).len(), 1, "{doc}");
    assert!(told(&doc)[0].contains(not_known), "{doc}");
    // The variables do reach the target beside it.
    let doc = run(&sample, &["run", "unit", "plain"], &env);
    let told = told(&doc);
    assert_eq!(told.len(), 2, "{doc}");
    assert!(told[0].contains("ran in place of"), "{doc}");
    assert!(told[1].contains(not_known), "{doc}");
}

/// The pinned release takes the place of one that is not installed too, and no download starts.
#[test]
fn the_pinned_compiler_wins_over_a_missing_one_that_the_shell_names() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let doc = run(&sample, &["run", "unit"], &shell(rustup.path(), "1.2.3"));
    let told = told(&doc);
    assert_eq!(told.len(), 1, "{doc}");
    for part in [
        "Rust 1.100.1",
        "ran in place of 1.2.3",
        "`RUSTUP_TOOLCHAIN=1.2.3`",
    ] {
        assert!(told[0].contains(part), "{part}: {told:?}");
    }
}

/// Rustup installs what the toolchain file asks for, such as its components, only when no variable
/// names the release. A shell that names none keeps that.
#[test]
fn a_missing_pinned_release_is_left_to_the_toolchain_file() {
    let command = "[target.named]\nboundary = \"sources\"\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", 'test -z \"$RUSTUP_TOOLCHAIN\"']\n";
    let rust = format!("{RUST}{command}");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    uninstall(rustup.path());
    run(&sample, &["run", "named"], &shell(rustup.path(), ""));
}

/// A project that tests several releases lets the shell choose, in its own config.
#[test]
fn the_shells_compiler_counts_when_the_project_passes_its_variable() {
    let rust = format!("{RUST}[cache]\npass-env = [\"RUSTUP_TOOLCHAIN\"]\n");
    let (sample, rustup) = (workspace(true, &rust, &[""]), two_toolchains());
    for (chosen, reused) in [("other", false), ("1.100.1", false), ("other", true)] {
        let doc = run(&sample, &["run", "unit"], &shell(rustup.path(), chosen));
        assert!(told(&doc).is_empty(), "{doc}");
        assert_eq!(
            doc["targets"][0]["reused"].is_object(),
            reused,
            "{chosen}: {doc}"
        );
    }
}

/// What chooses the compiler of the build itself beats every toolchain, so the result says which one
/// it stands for.
#[test]
fn a_run_names_a_compiler_that_the_pin_cannot_replace() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let rustc = rustup.path().join("toolchains/other/bin/rustc");
    let mut env = shell(rustup.path(), "1.100.1").to_vec();
    env.push(("RUSTC", rustc.to_str().unwrap()));
    for _ in 0..2 {
        let doc = run(&sample, &["run", "unit"], &env);
        set_aside(&doc, "`RUSTC=");
        assert!(told(&doc)[0].contains("`unit`"), "{doc}");
    }
}

/// An agent reads the end of a gate, so the verdict line itself names both compilers.
#[test]
fn a_gate_names_the_compiler_it_set_aside_on_its_verdict_line() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    // A busy machine could otherwise leave the gate too little memory for one Rust case.
    let limits = ["--max-threads", "2", "--max-memory", "6GiB"];
    let gate = [&["gate", "--test-all"][..], &limits].concat();
    let mut env = shell(rustup.path(), "other").to_vec();
    env.push(common::FIXED_QUEUE);
    for _ in 0..2 {
        set_aside(&run(&sample, &gate, &env), "`RUSTUP_TOOLCHAIN=other`");
    }
    env.extend([common::LIGHT_JOBS, ("CARGO_BUILD_JOBS", "2")]);
    let out = sample.run_in(sample.dir.path(), &gate, &env);
    let text = common::stdout(&out);
    let verdict = text.lines().find(|line| line.starts_with("fastgate gate "));
    let wanted = format!("pinned Rust 1.100.1, not {OTHER}");
    assert!(verdict.unwrap().contains(&wanted), "{text}");
}

/// Removes the pinned toolchain from `rustup`, whose other one stays.
fn uninstall(rustup: &Path) {
    let pinned = fs::read_dir(rustup.join("toolchains")).unwrap();
    let pinned = pinned.map(|entry| entry.unwrap().path());
    for path in pinned.filter(|path| path.is_symlink()) {
        fs::remove_file(path).unwrap();
    }
}

/// A machine without the pinned release says which one is missing, and no other release answers.
#[test]
fn a_pinned_release_that_is_not_installed_stops_the_run() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    uninstall(rustup.path());
    let env = shell(rustup.path(), "other");
    let (rc, doc) = run_native_json_in(&sample, sample.dir.path(), &["run", "unit"], &env);
    assert_eq!(rc, 3, "{doc}");
    let all = doc["diagnostics"].as_array().unwrap().iter();
    let missing =
        |one: &&Value| one["code"] == "FG6020" && one["cause"].to_string().contains("1.100.1");
    assert!(all.filter(missing).count() > 0, "{doc}");
}

/// An old rustup installs a missing release for any question, and fastgate stops a question that
/// takes too long. So a shim in front of rustup is not asked for one, and rustup itself says what is
/// missing.
#[test]
fn a_shim_is_not_asked_for_a_pinned_release_that_is_not_installed() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    uninstall(rustup.path());
    let asked = rustup.path().join("asked");
    let note = format!("echo \"${{RUSTUP_TOOLCHAIN-}}\" >> '{}';", asked.display());
    let (_shims, search, home) = shims(&note);
    let mut env = shell(rustup.path(), "other").to_vec();
    env.extend([("PATH", search.as_str()), ("CARGO_HOME", home.as_str())]);
    let (rc, doc) = run_native_json_in(&sample, sample.dir.path(), &["run", "unit"], &env);
    assert_eq!(rc, 3, "{doc}");
    let asked = fs::read_to_string(&asked).unwrap();
    let mut names: Vec<_> = asked.lines().collect();
    names.dedup();
    assert_eq!(names, ["other"], "{doc}");
}

/// The compiler that `RUSTC` names builds although the pinned release is missing, so no result may
/// say that the pinned one ran.
#[test]
fn a_missing_release_is_never_said_to_have_run() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    uninstall(rustup.path());
    let other = rustup.path().join("toolchains/other/bin");
    let search = std::env::var_os("PATH").unwrap();
    let entries = std::iter::once(other.clone()).chain(std::env::split_paths(&search));
    let search = std::env::join_paths(entries).unwrap();
    let mut env = shell(rustup.path(), "other").to_vec();
    let rustc = other.join("rustc");
    env.push(("RUSTC", rustc.to_str().unwrap()));
    env.push(("PATH", search.to_str().unwrap()));
    let (_, doc) = run_native_json_in(&sample, sample.dir.path(), &["run", "unit"], &env);
    for cause in told(&doc) {
        assert!(!cause.contains("ran in place of"), "{doc}");
        assert!(cause.contains("`RUSTC="), "{doc}");
    }
    assert!(!told(&doc).is_empty(), "{doc}");
}

/// Another compiler than the one of the pinned day must not answer for it, and a compiler does not
/// say which day's channel it came in.
#[test]
fn a_pinned_day_counts_like_a_pinned_release() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let file = sample.dir.path().join("rust-toolchain.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("1.100.1", "nightly-2026-12-01")).unwrap();
    let toolchains = rustup.path().join("toolchains");
    for entry in fs::read_dir(&toolchains).unwrap() {
        let path = entry.unwrap().path();
        if path.is_symlink() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let name = name.replace("1.100.1", "nightly-2026-12-01");
            fs::rename(&path, toolchains.join(name)).unwrap();
        }
    }
    let unit = ["run", "unit"];
    set_aside(
        &run(&sample, &unit, &shell(rustup.path(), "other")),
        "=other`",
    );
    let doc = run(&sample, &unit, &shell(rustup.path(), ""));
    assert!(told(&doc).is_empty(), "{doc}");
}

/// Every run pays for each question to a compiler. A pin costs an unchanged run one more than the
/// key of its pass asks, and a project that pins nothing pays for none.
#[test]
fn a_pin_costs_an_unchanged_run_one_question() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let programs = tempfile::tempdir().unwrap();
    let asked = programs.path().join("asked");
    let search = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&search)
        .map(|bin| bin.join("rustc"))
        .find(|at| at.is_file())
        .unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        asked.display(),
        real.display()
    );
    let rustc = programs.path().join("rustc");
    fs::write(&rustc, script).unwrap();
    fs::set_permissions(&rustc, fs::Permissions::from_mode(0o755)).unwrap();
    let entries = std::iter::once(programs.path().to_owned()).chain(std::env::split_paths(&search));
    let search = std::env::join_paths(entries).unwrap();
    let questions = [true, false].map(|pinned| {
        if !pinned {
            fs::remove_file(sample.dir.path().join("rust-toolchain.toml")).unwrap();
        }
        let mut env = shell(rustup.path(), if pinned { "" } else { "1.100.1" }).to_vec();
        env.push(("PATH", search.to_str().unwrap()));
        run(&sample, &["run", "unit"], &env);
        fs::write(&asked, "").unwrap();
        let doc = run(&sample, &["run", "unit"], &env);
        assert!(doc["targets"][0]["reused"].is_object(), "{doc}");
        fs::read_to_string(&asked).unwrap().lines().count()
    });
    assert_eq!(questions[0], questions[1] + 1, "{questions:?}");
}

/// The pin holds where the run asked for it. Cargo's config in another target's folder can still
/// choose another compiler, and the result says so.
#[test]
fn a_target_that_builds_with_another_compiler_is_named_although_the_pin_holds() {
    let rust =
        format!("{RUST}cwd = \"leaf\"\n[target.all]\nboundary = \"sources\"\nrunner = \"rust\"\n");
    let (sample, rustup) = (workspace(true, &rust, &[]), two_toolchains());
    let rustc = rustup.path().join("toolchains/other/bin/rustc");
    let dir = sample.dir.path().join("leaf/.cargo");
    fs::create_dir(&dir).unwrap();
    let text = format!("[build]\nrustc = \"{}\"\n", rustc.display());
    fs::write(dir.join("config.toml"), text).unwrap();
    let doc = run(&sample, &["run", "unit"], &shell(rustup.path(), ""));
    let told = told(&doc);
    assert_eq!(told.len(), 1, "{doc}");
    assert!(
        told[0].contains(OTHER) && told[0].contains("`unit`"),
        "{doc}"
    );
}
