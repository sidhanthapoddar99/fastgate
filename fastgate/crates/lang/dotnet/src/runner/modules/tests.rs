use super::Modules;
use crate::project::Project;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

const PLATFORM: &str = "Microsoft.Testing.Platform/2.0.0";
const XUNIT: &str = "xunit.v3.core.mtp-v2/3.2.0";
const TRX: &str = "Microsoft.Testing.Extensions.TrxReport/2.0.0";
const ABSTRACTIONS: &str = "Microsoft.Testing.Extensions.TrxReport.Abstractions/2.0.0";

fn write(root: &Path, file: &str, text: &str) {
    let file = root.join(file);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// What a restore writes, with the packages of each target framework.
fn assets(frameworks: &[&[&str]]) -> String {
    let target = |(at, packages): (usize, &&[&str])| {
        let packages = packages.iter().map(|name| format!("\"{name}\":{{}}"));
        format!(
            "\"net{at}.0\":{{{}}}",
            packages.collect::<Vec<_>>().join(",")
        )
    };
    let targets: Vec<_> = frameworks.iter().enumerate().map(target).collect();
    format!("{{\"version\":3,\"targets\":{{{}}}}}", targets.join(","))
}

fn solution(projects: &[&[&[&str]]]) -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().expect("temp");
    let mut text = String::from("<Solution>");
    for (at, frameworks) in projects.iter().enumerate() {
        write(dir.path(), &format!("t/P{at}/P{at}.csproj"), "");
        write(
            dir.path(),
            &format!("t/P{at}/obj/project.assets.json"),
            &assets(frameworks),
        );
        text.push_str(&format!("<Project Path=\"t/P{at}/P{at}.csproj\" />"));
    }
    write(dir.path(), "A.slnx", &text);
    let file = dir.path().join("A.slnx");
    (
        dir,
        Project {
            file,
            solution: true,
        },
    )
}

fn flag(projects: &[&[&[&str]]]) -> Option<&'static str> {
    let (_dir, project) = solution(projects);
    Modules::of(&project).unwrap().flag().unwrap()
}

#[test]
fn a_flag_is_given_only_when_every_module_knows_it() {
    let xunit: &[&[&str]] = &[&[PLATFORM, XUNIT, ABSTRACTIONS]];
    let extension: &[&[&str]] = &[&[PLATFORM, TRX, ABSTRACTIONS]];
    let neither: &[&[&str]] = &[&[PLATFORM, ABSTRACTIONS]];
    let library: &[&[&str]] = &[&["Newtonsoft.Json/13.0.1"]];
    assert_eq!(flag(&[xunit, library]), Some("--report-xunit-trx"));
    assert_eq!(flag(&[library, extension]), Some("--report-trx"));
    assert_eq!(flag(&[xunit, extension]), None);
    assert_eq!(flag(&[xunit, neither]), None);
    assert_eq!(flag(&[library]), None);
    // A package can be there for one framework alone.
    assert_eq!(flag(&[&[&[PLATFORM, XUNIT], &[PLATFORM]]]), None);
    assert_eq!(
        flag(&[&[&[PLATFORM, "xunit.v3.core/1.1.0"]]]),
        Some("--report-xunit-trx")
    );
}

#[test]
fn a_project_is_restored_when_nothing_changed_after_it() {
    let (dir, project) = solution(&[&[&[PLATFORM, XUNIT]]]);
    let restored = || Modules::of(&project).unwrap().restored();
    assert!(restored());
    let touch = |file: &str, seconds| {
        write(dir.path(), file, "");
        let file = fs::File::options().append(true).open(dir.path().join(file));
        let when = SystemTime::now() + Duration::from_secs(seconds);
        file.unwrap().set_modified(when).unwrap();
    };
    touch("Directory.Packages.props", 60);
    assert!(!restored());
    fs::remove_file(dir.path().join("Directory.Packages.props")).unwrap();
    touch("t/P0/P0.csproj", 60);
    assert!(!restored());
    touch("t/P0/P0.csproj", 0);
    fs::remove_dir_all(dir.path().join("t/P0/obj")).unwrap();
    assert!(!restored());
    let why = Modules::of(&project).unwrap().flag().unwrap_err();
    assert!(why.contains("was not restored"), "{why}");
}

#[test]
fn the_projects_come_from_either_format_and_their_output_from_either_layout() {
    let (dir, mut project) = solution(&[&[&[PLATFORM, XUNIT]]]);
    let old = "Project(\"{9A19}\") = \"P0\", \"t\\P0\\P0.csproj\", \"{1111}\"\nEndProject";
    write(dir.path(), "A.sln", old);
    project.file = dir.path().join("A.sln");
    let flag = |project: &Project| Modules::of(project).and_then(|modules| modules.flag());
    assert_eq!(flag(&project), Ok(Some("--report-xunit-trx")));
    let one = Project {
        file: dir.path().join("t/P0/P0.csproj"),
        solution: false,
    };
    assert_eq!(flag(&one), Ok(Some("--report-xunit-trx")));
    let to = "artifacts/obj/P0/project.assets.json";
    write(dir.path(), to, &assets(&[&[PLATFORM, TRX]]));
    fs::remove_dir_all(dir.path().join("t/P0/obj")).unwrap();
    assert_eq!(flag(&project), Ok(Some("--report-trx")));
    write(dir.path(), to, "{");
    assert!(flag(&project).is_err());
}

#[test]
fn projects_that_are_not_known_are_an_error() {
    let (dir, mut project) = solution(&[&[&[PLATFORM, XUNIT]]]);
    for (file, text, why) in [
        ("A.slnf", "{}", "is a filter"),
        ("B.slnx", "<Solution/>", "names no project"),
    ] {
        write(dir.path(), file, text);
        project.file = dir.path().join(file);
        let said = Modules::of(&project).map(|_| ()).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
}
