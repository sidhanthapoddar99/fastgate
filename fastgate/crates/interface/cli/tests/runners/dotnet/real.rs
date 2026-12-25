//! The .NET SDK itself over small xunit solutions. The tests need `dotnet` on `PATH` and packages
//! from NuGet.

use super::says;
use crate::common::{NO_NETWORK, Sample, commit, document, git_command, target};
use serde_json::Value;
use std::path::PathBuf;

const TESTS: &str = r#"using Xunit;
namespace Shop;
public class Cart {
    [Fact] public void Adds() => Assert.Equal(2, Sum.Of(1, 1));
    [Theory, InlineData(1), InlineData(2)] public void Takes(int n) => Assert.True(n > 0);
    [Fact(Skip = "later")] public void Waits() { }
    [Fact] public void Width() => Assert.InRange(System.Environment.ProcessorCount, 1, 2);
    public class Inner { [Fact] public void Deep() { } }
}
"#;

/// A solution of two test projects and the library they test, for the installed SDK.
fn solution(packages: &str, properties: &str) -> Sample {
    let sample = Sample::new();
    // `Width` expects each test project to see the threads that the check got.
    sample.machine("cpu=2");
    let out = std::process::Command::new("dotnet")
        .arg("--version")
        .output();
    let version = String::from_utf8(out.expect("dotnet").stdout).expect("a version");
    let major = version.split('.').next().expect("a major version");
    let framework = format!("<TargetFramework>net{major}.0</TargetFramework>");
    let project = |inside: &str| {
        let sdk = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>";
        format!("{sdk}{framework}{inside}</Project>")
    };
    let tests = project(&format!(
        "{properties}</PropertyGroup><ItemGroup>{packages}<ProjectReference \
         Include=\"../Sum/Sum.csproj\" /></ItemGroup>"
    ));
    let mut text = "Microsoft Visual Studio Solution File, Format Version 12.00\n".to_owned();
    let mut built = String::new();
    for (at, name) in ["Sum", "A.Tests", "B.Tests"].iter().enumerate() {
        let id = format!("{{{at}1111111-1111-1111-1111-111111111111}}");
        text.push_str(&format!(
            "Project(\"{{9A19103F-16F7-4668-BE54-9A1E7A4F7556}}\") = \"{name}\", \
             \"{name}\\{name}.csproj\", \"{id}\"\nEndProject\n"
        ));
        for what in ["ActiveCfg", "Build.0"] {
            built.push_str(&format!("{id}.Debug|Any CPU.{what} = Debug|Any CPU\n"));
        }
    }
    text.push_str(&format!(
        "Global\nGlobalSection(SolutionConfigurationPlatforms) = preSolution\nDebug|Any CPU = \
         Debug|Any CPU\nEndGlobalSection\nGlobalSection(ProjectConfigurationPlatforms) = \
         postSolution\n{built}EndGlobalSection\nEndGlobal\n"
    ));
    sample.write("All.sln", &text);
    sample.write("Sum/Sum.csproj", &project("</PropertyGroup>"));
    sample.write(
        "Sum/Sum.cs",
        "public static class Sum { public static int Of(int a, int b) => a + b; }",
    );
    for name in ["A.Tests", "B.Tests"] {
        sample.write(&format!("{name}/{name}.csproj"), &tests);
        sample.write(&format!("{name}/Cart.cs"), TESTS);
    }
    sample.write(".gitignore", "bin\nobj\n.git-fixture-home/\n/logs/\n");
    let net = "language: csharp\npaths: ['**']\nparallel: true\ntest: { unit: {} }\n";
    sample.config(&[
        ("fastgate.yaml", "checks: { reuse: true }\n"),
        ("boundaries/net.yaml", net),
    ]);
    commit(sample.dir.path(), "the solution");
    sample
}

/// A run that may fetch packages. They go to the user's own NuGet folder, because the sample's home
/// can lie in memory, where they would take most of what the run may use.
fn run(sample: &Sample) -> (Value, i32, [u64; 3]) {
    let mut command = sample.kept_command();
    for (proxy, _) in NO_NETWORK {
        command.env_remove(proxy);
    }
    let packages = std::env::var_os("NUGET_PACKAGES").map(PathBuf::from);
    let packages = packages.or_else(|| Some(std::env::home_dir()?.join(".nuget/packages")));
    command.env("NUGET_PACKAGES", packages.expect("a home"));
    // NuGet's lock over that folder lies in its scratch folder, normally below a run's own `TMPDIR`.
    let scratch = concat!(env!("CARGO_TARGET_TMPDIR"), "/nuget");
    command.env("NUGET_SCRATCH", scratch);
    let out = command.args(["run", "net.unit", "--no-fail-fast", "--json"]);
    let (doc, exit) = document(&out.output().expect("run fastgate"));
    let counts = ["passed", "failed", "skipped"];
    let counts = counts.map(|key| doc["cases"][key].as_u64().unwrap_or_default());
    (doc, exit, counts)
}

/// A pass, its reuse, a failed test and a build that fails.
fn passes_and_fails(sample: &Sample) {
    let (doc, exit, counts) = run(sample);
    assert_eq!((exit, counts), (0, [10, 0, 2]), "{doc:#}");
    let status = git_command(sample.dir.path(), &["status", "--porcelain"]).output();
    assert_eq!(status.expect("git status").stdout, b"");

    // The first use of .NET writes the user's NuGet settings, so the second pass is the one kept.
    run(sample);
    let (doc, exit, _) = run(sample);
    assert_eq!(exit, 0, "{doc:#}");
    assert!(!target(&doc, "net.unit")["reused"].is_null(), "{doc:#}");

    let sum = "public static class Sum { public static int Of(int a, int b) => a - b; }";
    sample.write("Sum/Sum.cs", sum);
    let (doc, exit, counts) = run(sample);
    assert_eq!((exit, counts), (1, [8, 2, 2]), "{doc:#}");
    let failures = doc["failures"].to_string();
    assert!(failures.contains("A.Tests Shop.Cart.Adds"), "{failures}");

    sample.write("Sum/Sum.cs", "public static class Sum { int }");
    let (doc, exit, _) = run(sample);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "the build failed: error CS");
    says(&doc, "Sum/Sum.cs");
}

#[test]
#[ignore = "needs the .NET SDK and NuGet"]
fn vstest_runs_a_solution_of_xunit_projects() {
    passes_and_fails(&solution(
        "<PackageReference Include=\"Microsoft.NET.Test.Sdk\" Version=\"17.14.1\" />\
         <PackageReference Include=\"xunit\" Version=\"2.9.3\" />\
         <PackageReference Include=\"xunit.runner.visualstudio\" Version=\"3.1.4\" />",
        "",
    ));
}

#[test]
#[ignore = "needs the .NET SDK 10 and NuGet"]
fn the_testing_platform_runs_a_solution_of_xunit_v3_projects() {
    let sample = solution(
        "<PackageReference Include=\"xunit.v3\" Version=\"3.1.0\" />",
        "<OutputType>Exe</OutputType>",
    );
    let runner = r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#;
    sample.write("global.json", runner);
    commit(sample.dir.path(), "the platform");
    passes_and_fails(&sample);
}

/// Two MSTest projects on the platform, with these packages and properties more.
fn mstest(packages: &str, properties: &str) -> Sample {
    let sample = solution(
        &format!(
            "<PackageReference Include=\"MSTest.TestFramework\" Version=\"3.10.4\" />\
             <PackageReference Include=\"MSTest.TestAdapter\" Version=\"3.10.4\" />{packages}"
        ),
        &format!(
            "<OutputType>Exe</OutputType><EnableMSTestRunner>true</EnableMSTestRunner>{properties}"
        ),
    );
    for name in ["A.Tests", "B.Tests"] {
        let tests = "using Microsoft.VisualStudio.TestTools.UnitTesting;\n[TestClass] public \
                     class Cart { [TestMethod] public void Adds() => Assert.AreEqual(2, Sum.Of(1, \
                     1)); }";
        sample.write(&format!("{name}/Cart.cs"), tests);
    }
    let runner = r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#;
    sample.write("global.json", runner);
    commit(sample.dir.path(), "the platform");
    sample
}

/// `dotnet` starts the module of a project without an app host, so the words that start it must
/// stay.
#[test]
#[ignore = "needs the .NET SDK 10 and NuGet"]
fn the_testing_platform_reports_a_project_without_an_app_host() {
    let sample = mstest(
        "<PackageReference Include=\"Microsoft.Testing.Extensions.TrxReport\" Version=\"1.8.4\" />",
        "<UseAppHost Condition=\"'$(MSBuildProjectName)' == 'B.Tests'\">false</UseAppHost>",
    );
    let (doc, exit, counts) = run(&sample);
    assert_eq!((exit, counts), (0, [2, 0, 0]), "{doc:#}");
}

/// Without a package that writes a report, the exit code is all there is.
#[test]
#[ignore = "needs the .NET SDK 10 and NuGet"]
fn the_testing_platform_without_reports_is_one_case() {
    let sample = mstest("", "");
    let (doc, exit, _) = run(&sample);
    assert_eq!(exit, 0, "{doc:#}");
    says(&doc, "Microsoft.Testing.Extensions.TrxReport");
    let sum = "public static class Sum { public static int Of(int a, int b) => a - b; }";
    sample.write("Sum/Sum.cs", sum);
    let (doc, exit, _) = run(&sample);
    assert_eq!(exit, 1, "{doc:#}");
}
