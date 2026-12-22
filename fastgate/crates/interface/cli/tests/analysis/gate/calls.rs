//! How often one gate asks Git and mise when nothing changed, and that it asks again once
//! something did.

use super::command_units::unit;
use super::{CONFIG, Sample, commit, fixture, gate_with_env, guard_off, statuses};
use crate::common::write_script;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Where the real tools are.
const SYSTEM: &str = "/usr/bin:/bin";

/// A program that every command target counts as one it may start.
const TOOL: &str = "perl";

/// Git and mise in front of the real tools, which log each call. `perl` is mise's stand-in, and
/// mise lists the folders in `folders`, or in `later` once it was asked for them `switch` times.
struct Tools {
    dir: tempfile::TempDir,
    path: String,
}

impl Tools {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        for folder in ["bin", "shims", "one", "two"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let git = real("git");
        let log = format!("printf '%s\\n' \"$*\" >> '{root}/git'");
        let body = format!("#!/bin/sh\n{log}\nexec '{}' \"$@\"\n", git.display());
        write_script(&dir.path().join("bin/git"), &body);
        let mise = format!(
            "#!/bin/sh\ncd '{root}' || exit 1\nlist() {{\n  switch=$(cat switch 2>/dev/null || echo 99)\n  \
             if [ \"$(grep -c bin-paths mise)\" -gt \"$switch\" ]; then cat later; else cat folders; fi\n}}\n\
             find() {{ for d in $(list); do [ -x \"$d/$1\" ] && echo \"$d/$1\" && return; done; return 1; }}\n\
             case \"${{0##*/}} $1\" in\n\
             'mise bin-paths') echo \"$*\" >> mise; list;;\n\
             'mise which') echo \"$*\" >> mise; find \"$2\";;\n\
             *) p=$(find \"${{0##*/}}\") || exit 1; exec \"$p\" \"$@\";;\nesac\n"
        );
        write_script(&dir.path().join("bin/mise"), &mise);
        let shim = dir.path().join("shims").join(TOOL);
        std::os::unix::fs::symlink(dir.path().join("bin/mise"), shim).unwrap();
        write_script(&dir.path().join("one").join(TOOL), "#!/bin/sh\nexit 0\n");
        write_script(&dir.path().join("two").join(TOOL), "#!/bin/sh\nexit 1\n");
        let path = format!("{root}/shims:{root}/bin:{SYSTEM}");
        let tools = Self { dir, path };
        tools.write("folders", &format!("{root}/one\n"));
        tools.write("later", &format!("{root}/two\n"));
        tools
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn start_count(&self) {
        self.write("git", "");
        self.write("mise", "");
    }

    /// How many calls of `tool` since the count began hold `words`.
    fn count(&self, tool: &str, words: &str) -> usize {
        let calls = fs::read_to_string(self.dir.path().join(tool)).unwrap();
        calls.lines().filter(|call| call.contains(words)).count()
    }

    fn gate(&self, sample: &Sample, expected: i32) -> Value {
        gate_with_env(sample, &["--all"], expected, &[("PATH", &self.path)])
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap()
    }
}

fn real(name: &str) -> PathBuf {
    let at = |dir| Path::new(dir).join(name);
    let mut found = SYSTEM.split(':').map(at);
    found.find(|path| path.is_file()).expect("a real tool")
}

/// A command on the check rung that runs mise's tool, in a boundary of its own, so an edit of the
/// test's files leaves its pass alone.
fn contract() -> String {
    format!(
        "\n[boundary.lane-contract]\npaths = ['app/contract']\n[target.contract]\n\
         boundary = 'lane-contract'\nrunner = 'command'\nrung = 'check'\n\
         command = ['{TOOL}', 'app/contract']\ncache-inputs = 'declared'\nreads = ['app/contract']\n"
    )
}

fn with_config(sample: Sample, config: &str) -> Sample {
    sample.write("app/contract", "ok\n");
    sample.write("fastgate.toml", config);
    commit(sample.dir.path(), "a command on the check rung");
    sample
}

/// The gate's sample with [`contract`] and the test command `test`.
fn sample(test: &str) -> Sample {
    let config = CONFIG.replace("test \\\"$(cat verdict.txt)\\\" = pass", test);
    with_config(fixture(), &(config + &contract()))
}

/// The gate's sample with [`contract`] and a command on each native rung. The fixture's native
/// tools are scripts, which run every time, and here every rung answers from its pass.
fn quiet_sample() -> Sample {
    let native = CONFIG.find("[target.app-lint]").unwrap();
    let mut config = CONFIG[..native].to_owned() + &contract();
    let sample = fixture();
    for (name, rung) in [("s", "lint"), ("t", "typecheck")] {
        config += &unit(name, rung, name);
        sample.write(&format!("app/{name}"), "ok\n");
    }
    with_config(sample, &config)
}

#[test]
fn an_unchanged_gate_asks_git_and_mise_once_for_each_answer() {
    if guard_off() {
        return;
    }
    let (sample, tools) = (quiet_sample(), Tools::new());
    tools.gate(&sample, 0);
    tools.start_count();
    let doc = tools.gate(&sample, 0);
    assert_eq!(statuses(&doc), ["passed"; 4]);
    let (git, mise) = (tools.read("git"), tools.read("mise"));
    let asked = format!("which {TOOL}");
    assert_eq!(tools.count("mise", &asked), 1, "{mise}");
    // The gate looks at its tests and its worker at the commands of three rungs, and each look is
    // confirmed by a second one.
    let looks = 4;
    assert!(tools.count("mise", "bin-paths") <= 2 * looks, "{mise}");
    for (words, most) in [
        // The gate and its worker each select once, and each first look starts from a listing
        // made before it.
        ("--stage --cached --others", 2 + looks),
        // A look that starts from the look before it takes what that one read as well.
        ("--directory --ignored", 2 * looks),
        ("--verify --quiet HEAD", 2),
        ("diff --raw", 4),
        // Each process opens the checkout once, and each look checks twice that it did not move.
        ("rev-parse --is-inside-work-tree", 2 + 2 * looks),
        // The listing holds the names and the entries.
        ("ls-files -z --cached --others", 0),
        ("ls-files --stage", 0),
    ] {
        let calls = tools.count("git", words);
        assert!(calls <= most, "{words}: {calls} calls, over {most}:\n{git}");
    }
    assert!(!git.lines().any(|call| call.ends_with("ls-files -z")));
}

/// Runs the gate until every pass is stored, then once more with a test that runs `act`, and wants
/// the check rung's command to run the program that mise starts by then, which fails.
fn switched_by_a_test(folders: &str, act: impl Fn(&str) -> String) {
    if guard_off() {
        return;
    }
    let tools = Tools::new();
    let root = tools.dir.path().display().to_string();
    fs::create_dir(tools.dir.path().join("zero")).unwrap();
    tools.write("folders", &folders.replace("ROOT", &root));
    tools.write("act", "");
    let sample = sample(&format!("sh '{root}/act'"));
    tools.gate(&sample, 0);
    let doc = tools.gate(&sample, 0);
    let contract = &doc["rungs"][3]["details"]["commands"]["targets"][0];
    assert!(contract["reused"]["origin"].is_string(), "{contract:#}");
    tools.write("act", &act(&root));
    // Only the test's own input changes, so the command keeps the key of its stored pass.
    sample.write("verdict.txt", "again\n");
    let doc = tools.gate(&sample, 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "failed"]);
}

#[test]
fn a_test_that_changes_the_settings_of_mise_is_seen_by_the_check_rung() {
    switched_by_a_test("ROOT/one\n", |root| {
        format!("cat '{root}/later' > '{root}/folders'")
    });
}

/// Mise lists the same folders, and starts the program that came into the earlier one.
#[test]
fn a_test_that_installs_a_program_is_seen_by_the_check_rung() {
    switched_by_a_test("ROOT/zero\nROOT/one\n", |root| {
        format!("cp '{root}/two/{TOOL}' '{root}/zero/{TOOL}'")
    });
}

/// Someone switches the tool between the look that found a pass and the look that confirms it.
#[test]
fn a_switch_of_the_tool_between_two_looks_reuses_no_pass() {
    if guard_off() {
        return;
    }
    let (sample, tools) = (quiet_sample(), Tools::new());
    tools.gate(&sample, 0);
    for asked in 1..=4 {
        tools.start_count();
        tools.write("switch", &asked.to_string());
        let doc = tools.gate(&sample, 1);
        assert_eq!(statuses(&doc)[3], "failed", "after {asked}: {doc}");
    }
}
