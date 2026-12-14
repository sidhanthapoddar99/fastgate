use super::{Project, starts_modules};
use std::fs;
use std::path::Path;

fn folder(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp");
    for file in files {
        let file = dir.path().join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    }
    dir
}

fn found(files: &[&str], named: Option<&str>) -> Result<(String, bool), String> {
    let dir = folder(files);
    let project = Project::find(dir.path(), named)?;
    let file = project.file.strip_prefix(dir.path()).unwrap();
    Ok((file.to_str().unwrap().to_owned(), project.solution))
}

#[test]
fn the_one_solution_comes_before_the_projects() {
    let said = |files: &[&str]| found(files, None).unwrap();
    assert_eq!(said(&["A.sln", "B.csproj"]), ("A.sln".into(), true));
    assert_eq!(said(&["A.sln", "A.slnx"]), ("A.slnx".into(), true));
    assert_eq!(said(&["A.slnf", "A.sln"]), ("A.sln".into(), true));
    assert_eq!(said(&["B.fsproj", "x.cs"]), ("B.fsproj".into(), false));
}

#[test]
fn a_folder_with_several_names_them_all() {
    for (files, names) in [
        (&["A.sln", "B.slnx"][..], "A.sln and B.slnx"),
        (&["A.csproj", "B.vbproj"][..], "A.csproj and B.vbproj"),
        (&["x.cs"][..], "no solution and no project"),
    ] {
        let why = found(files, None).unwrap_err();
        assert!(
            why.contains(names) && why.contains("`project-file`"),
            "{why}"
        );
    }
}

#[test]
fn a_named_file_must_be_one_that_can_be_tested() {
    let files = [
        "a/A.sln",
        "a/B.slnf",
        "a/C.csproj",
        "a/x.cs",
        "One.sln",
        "Two.sln",
    ];
    let said = |named| found(&files, Some(named));
    assert_eq!(said("a/B.slnf"), Ok(("a/B.slnf".into(), true)));
    assert_eq!(said("a/C.csproj"), Ok(("a/C.csproj".into(), false)));
    assert_eq!(said("a"), Ok(("a/A.sln".into(), true)));
    assert!(
        said("a/x.cs")
            .unwrap_err()
            .contains("no solution and no project")
    );
    assert!(said("b.sln").unwrap_err().contains("is no file"));
}

#[test]
fn the_nearest_global_json_chooses_the_platform() {
    let dir = folder(&["a/b/x.cs", "c/x.cs"]);
    let write = |at: &str, runner: &str| {
        let text = format!("{{ // the tests\n \"test\": {{ \"runner\": \"{runner}\", }},\n}}");
        fs::write(dir.path().join(at), text).unwrap();
    };
    let own = |at: &str, version| starts_modules(&dir.path().join(at), version);
    assert_eq!(own("a/b", "10.0.100"), Ok(false));
    write("global.json", "microsoft.testing.platform");
    assert_eq!(own("a/b", "10.0.100"), Ok(true));
    assert_eq!(
        own("a/b", "9.0.300"),
        Ok(false),
        "an older SDK does not read it"
    );
    write("a/global.json", "VSTest");
    assert_eq!(own("a/b", "10.0.100"), Ok(false));
    assert_eq!(own("c", "11.0.100-rc.1"), Ok(true));
    fs::write(dir.path().join("global.json"), "{").unwrap();
    assert!(own("c", "10.0.100").unwrap_err().contains("global.json"));
}

#[test]
fn a_missing_folder_is_an_error() {
    assert!(Project::find(Path::new("/nowhere/at/all"), None).is_err());
}
