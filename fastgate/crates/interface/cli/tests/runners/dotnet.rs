//! The .NET runner through the CLI. A stand-in program writes the reports that the test gives it,
//! so these tests need no .NET SDK. `real` runs the SDK itself.

use crate::common::{LIGHT_JOBS, Sample, code, write, write_script};
use serde_json::Value;

mod judged;
mod platform;
mod real;
mod reuse;

/// Notes each call, and writes the reports and the exit that the test prepared. It leaves a
/// server behind when the test asks for one, as the compiler does. VSTest gives each report a name
/// of its own. Modules that start themselves all pick one name, so only their folders, which the
/// targets file gives them, keep their reports apart.
const TOOL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
case $1 in
  --version) cat "$dir/version"; exit "$(cat "$dir/version-exit")" ;;
  restore)
    mkdir -p A/obj && cp "$dir/assets" A/obj/project.assets.json
    cat "$dir/restore"
    exit "$(cat "$dir/restore-exit")" ;;
  *VBCSCompiler.dll) test ! -e "$dir/server" || kill "$(cat "$dir/server")"; exit 0 ;;
esac
env > "$dir/env"
mkdir -p A/bin A/obj && date +%N > A/bin/made && date +%N > A/obj/made
if test -e "$dir/serves"; then sleep 60 > /dev/null 2>&1 & echo $! > "$dir/server"; fi
before= to= own=
for word; do
  case $word in --report-*) own=yes ;; esac
  test "$before" != --results-directory || to=$word
  before=$word
done
targets=${AfterMicrosoftNETSdkTargets%%;*}
test ! -e "$targets" || date -r "$targets" +%Y > "$dir/targets-year"
for file in "$dir"/*.trx; do
  test -e "$file" && test ! -e "$dir/own-targets" || continue
  if test -z "$own"; then cp "$file" "$to"; continue; fi
  place=$(sed -n 's/.*--results-directory "\([^"]*\)".*/\1/p' "$targets" |
    sed "s|\$(FastgateReports)|$FastgateReports|; s|\$(MSBuildProjectName)|$(basename "$file" .trx)|
      s|\$(TargetFramework)|net10.0|")
  mkdir -p "${to:-$place}" && cp "$file" "${to:-$place}/same.trx"
done
cat "$dir/stdout"
exit "$(cat "$dir/exit")"
"#;

/// The file of the boundary `net`, whose one check is `net.unit`.
const NET: &str = ".fastgate/boundaries/net.yaml";

/// A solution with one test project, whose `dotnet` is the stand-in.
struct Project {
    sample: Sample,
    bin: tempfile::TempDir,
}

impl Project {
    /// `keys` are those of the group of tests.
    fn new(keys: &str) -> Self {
        let sample = Sample::new();
        let bin = tempfile::tempdir().expect("a folder for the stand-in");
        write_script(&bin.path().join("dotnet"), TOOL);
        let path = format!("{}:/usr/bin:/bin", bin.path().display());
        let net = format!(
            "language: csharp\npaths: ['**']\nenv: {{ PATH: '{path}' }}\ntest: {{ unit: {{ {keys} }} }}\n"
        );
        sample.config(&[
            ("fastgate.yaml", "checks: { reuse: true }\n"),
            ("boundaries/net.yaml", &net),
        ]);
        sample.machine("cpu=2");
        sample.write(".gitignore", "bin\nobj\n.git-fixture-home/\n/logs/\n");
        sample.write(
            "All.slnx",
            "<Solution><Project Path=\"A/A.csproj\" /></Solution>",
        );
        sample.write("A/A.csproj", "<Project/>");
        let project = Self { sample, bin };
        project.sdk("8.0.100");
        for (name, text) in [
            ("assets", "{\"targets\":{}}"),
            ("restore", ""),
            ("version-exit", "0"),
            ("restore-exit", "0"),
        ] {
            project.tool(name, text);
        }
        project.ends(0, "");
        project
    }

    /// What the stand-in reads from its own folder.
    fn tool(&self, name: &str, text: &str) {
        write(self.bin.path(), name, text);
    }

    fn sdk(&self, version: &str) {
        self.tool("version", &format!("{version}\n"));
        self.tool(
            &format!("sdk/{version}/Roslyn/bincore/VBCSCompiler.dll"),
            "",
        );
    }

    fn ends(&self, exit: i32, stdout: &str) {
        self.tool("exit", &exit.to_string());
        self.tool("stdout", stdout);
    }

    /// The report of one module, with the outcome of each test.
    fn reports(&self, file: &str, module: &str, tests: &[(&str, &str)]) {
        let mut results = String::new();
        let mut places = String::new();
        for (id, (name, outcome)) in tests.iter().enumerate() {
            results.push_str(&format!(
                "<UnitTestResult testId=\"{id}\" testName=\"{name}\" duration=\"00:00:00.0010000\" \
                 outcome=\"{outcome}\"><Output><ErrorInfo><Message>{name} broke</Message>\
                 </ErrorInfo></Output></UnitTestResult>"
            ));
            places.push_str(&format!(
                "<UnitTest id=\"{id}\"><TestMethod codeBase=\"{module}\" className=\"N.C\" \
                 name=\"{name}\" /></UnitTest>"
            ));
        }
        self.tool(
            &format!("{file}.trx"),
            &format!(
                "<TestRun><Results>{results}</Results><TestDefinitions>{places}</TestDefinitions>\
                 <ResultSummary><Counters total=\"{}\" /></ResultSummary></TestRun>",
                tests.len()
            ),
        );
    }

    /// The report of a module that ended before any test did.
    fn crashes(&self, file: &str) {
        self.tool(
            &format!("{file}.trx"),
            "<TestRun><ResultSummary><Counters total=\"0\" /><RunInfos><RunInfo outcome=\"Error\">\
             <Text>Test host process crashed</Text></RunInfo></RunInfos></ResultSummary></TestRun>",
        );
    }

    fn run(&self, args: &[&str]) -> (Value, i32) {
        let args = [&["run", "net.unit", "--no-fail-fast"], args].concat();
        let (doc, out) = self.sample.json_env(&args, &[LIGHT_JOBS]);
        (doc, code(&out))
    }

    /// The commands that the stand-in got so far, in order.
    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.bin.path().join("calls"));
        let calls = calls.unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn told(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin.path().join(name)).expect("the stand-in ran")
    }

    /// Rewrites the boundary with `from` replaced by `to`.
    fn configure(&self, from: &str, to: &str) {
        let file = self.sample.dir.path().join(NET);
        let config = std::fs::read_to_string(file).expect("the boundary");
        assert!(config.contains(from), "{config}");
        self.sample.write(NET, &config.replace(from, to));
    }

    /// The variable that the tests saw.
    fn saw(&self, name: &str) -> Option<String> {
        let env = self.told("env");
        let start = format!("{name}=");
        env.lines()
            .find_map(|line| line.strip_prefix(&start))
            .map(str::to_owned)
    }
}

const A: &str = "/r/A/bin/Debug/net8.0/A.dll";
/// Names the files that the SDK reads at the end of each project.
const AFTER_SDK: &str = "AfterMicrosoftNETSdkTargets";

#[track_caller]
fn says(doc: &Value, text: &str) {
    let all = doc["diagnostics"].as_array().expect("diagnostics");
    let found = all.iter().any(|d| d.to_string().contains(text));
    assert!(found, "no `{text}`: {doc:#}");
}

fn counts(doc: &Value) -> [u64; 3] {
    ["passed", "failed", "skipped"].map(|key| doc["cases"][key].as_u64().expect("a count"))
}

#[test]
fn a_solution_runs_once_on_the_granted_width_with_servers_of_its_own() {
    let project = Project::new("build-type: Release, flags: ['--coverage']");
    project.reports(
        "one",
        A,
        &[("N.C.Adds", "Passed"), ("Later", "NotExecuted")],
    );
    project.reports(
        "two",
        "/r/B/bin/Debug/net8.0/B.dll",
        &[("N.C.Adds", "Passed")],
    );
    project.tool("serves", "");
    let (doc, exit) = project.run(&[]);
    assert_eq!((exit, counts(&doc)), (0, [2, 0, 1]), "{doc:#}");
    assert_eq!(doc["targets"][0]["tool"], ".NET SDK 8.0.100", "{doc:#}");
    let calls = project.calls();
    let [version, test, stop] = &calls[..] else {
        panic!("{calls:?}");
    };
    assert_eq!(version, "--version");
    let words: Vec<_> = test.split(' ').collect();
    assert!(words[1].ends_with("/All.slnx"), "{test}");
    assert_eq!(words[0], "test");
    assert_eq!(words[2..5], ["--logger", "trx", "--results-directory"]);
    let own = [
        "-m:2",
        "-nologo",
        "--configuration",
        "Release",
        "--coverage",
    ];
    assert_eq!(words[6..], own);
    let pipe = project.saw("SharedCompilationId").expect("a pipe");
    assert!(pipe.starts_with("fastgate-"), "{pipe}");
    assert!(
        stop.ends_with(&format!("VBCSCompiler.dll -pipename:{pipe} -shutdown")),
        "{stop}"
    );
    for (name, value) in [
        ("DOTNET_PROCESSOR_COUNT", "2"),
        ("MSBUILDDISABLENODEREUSE", "1"),
        ("DOTNET_CLI_USE_MSBUILD_SERVER", "false"),
        ("DOTNET_CLI_UI_LANGUAGE", "en"),
    ] {
        assert_eq!(project.saw(name).as_deref(), Some(value), "{name}");
    }
}

#[test]
fn a_compiler_server_that_nothing_could_stop_is_not_started() {
    let project = Project::new("");
    std::fs::remove_dir_all(project.bin.path().join("sdk/8.0.100/Roslyn")).unwrap();
    project.reports("one", A, &[("Adds", "Passed")]);
    project.configure("env: { ", "env: { DOTNET_PROCESSOR_COUNT: '7', ");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(
        project.saw("UseSharedCompilation").as_deref(),
        Some("false")
    );
    assert_eq!(project.saw("SharedCompilationId"), None);
    assert_eq!(project.calls().len(), 2);
    let seen = project.saw("DOTNET_PROCESSOR_COUNT");
    assert_eq!(seen.as_deref(), Some("7"), "the check's own value wins");
}

#[test]
fn a_check_that_cannot_start_says_why() {
    let project = Project::new("");
    project.tool("version-exit", "145");
    project.tool(
        "version",
        "\nThe command could not be loaded: install 9.0.100\n",
    );
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "The command could not be loaded");
    let project = Project::new("");
    project.sample.write("Other.sln", "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "All.slnx and Other.sln");
    assert!(project.calls().is_empty());
}

#[test]
fn nuget_scratch_defaults_to_a_shared_folder_unless_set() {
    let project = Project::new("");
    project.reports("one", A, &[("Adds", "Passed")]);
    let packages = project.bin.path().join("user/.nuget/packages");
    let args = ["run", "net.unit", "--no-fail-fast"];
    let (doc, out) = project.sample.json_env(
        &args,
        &[LIGHT_JOBS, ("NUGET_PACKAGES", packages.to_str().unwrap())],
    );
    assert_eq!(code(&out), 0, "{doc:#}");
    let expected = project.bin.path().join("user/.nuget/scratch");
    assert_eq!(
        project.saw("NUGET_SCRATCH").as_deref(),
        Some(expected.to_str().unwrap()),
        "shared scratch beside NUGET_PACKAGES"
    );

    let (doc, out) = project.sample.json_env(
        &args,
        &[
            LIGHT_JOBS,
            ("NUGET_PACKAGES", packages.to_str().unwrap()),
            ("NUGET_SCRATCH", "/user/scratch"),
        ],
    );
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(
        project.saw("NUGET_SCRATCH").as_deref(),
        Some("/user/scratch"),
        "user NUGET_SCRATCH wins"
    );

    project.configure("env: { ", "env: { NUGET_SCRATCH: '/project/scratch', ");
    let (doc, out) = project.sample.json_env(
        &args,
        &[
            LIGHT_JOBS,
            ("NUGET_PACKAGES", packages.to_str().unwrap()),
            ("NUGET_SCRATCH", "/user/scratch"),
        ],
    );
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(
        project.saw("NUGET_SCRATCH").as_deref(),
        Some("/project/scratch"),
        "project NUGET_SCRATCH wins"
    );
}
