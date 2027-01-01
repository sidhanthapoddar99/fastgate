use super::{CARGO, CHECK, CUSTOM, Project, commit, fs, why};

#[test]
fn the_run_and_why_name_the_folder_that_crossed_the_ignored_limit() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/first/\n/last/\n");
    commit(project.root(), "two ignored roots");
    // Git gives these roots in path order. The largest is not the one
    // whose nested listing takes the shared count over the limit.
    for (folder, entries) in [("first", 40_000), ("last/data", 10_001)] {
        let dir = project.root().join(folder);
        fs::create_dir_all(&dir).unwrap();
        for i in 0..entries {
            fs::File::create(dir.join(i.to_string())).unwrap();
        }
    }
    let report = project.fresh("shared ignored budget");
    let check = |text: &str| {
        assert!(
            text.contains("50,000") && text.contains("last/data"),
            "{text}"
        );
        assert!(!text.contains("holds most"), "{text}");
    };
    check(why(&report));
    let out = project
        .sample
        .kept_command()
        .args(["why", CHECK])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    check(&String::from_utf8_lossy(&out.stdout));
}

#[test]
fn a_negation_silences_the_hint_but_preserves_the_limit() {
    let p = Project::custom(CUSTOM);
    p.write(".gitignore", "/build-data/\n");
    let folder = p.root().join("build-data/logs");
    fs::create_dir_all(&folder).unwrap();
    for i in 0..50_001 {
        fs::File::create(folder.join(i.to_string())).unwrap();
    }
    commit(p.root(), "ignored reports");
    let check = || {
        let out = p
            .sample
            .kept_command()
            .args(["check", "--json"])
            .output()
            .unwrap();
        let (report, code) = super::document(&out);
        assert_eq!(code, 0, "{report}");
        report["hints"].to_string()
    };
    let first = p.fresh("too many files");
    assert!(check().contains("!/build-data/logs"));
    for needle in [
        "/build-data/logs",
        "!/build-data/logs",
        ".fastignore",
        "every depth",
    ] {
        assert!(why(&first).contains(needle), "{first}");
    }
    p.write(".fastignore", "!/build-data/logs\n");
    commit(p.root(), "the logs are inputs");
    assert!(!check().contains("!/build-data/logs"));
    let second = p.fresh("the limit still applies");
    assert!(
        why(&second).contains("50,000") && !why(&second).contains("add `"),
        "{second}"
    );
    p.write(".fastignore", "/build-data/logs\n");
    commit(p.root(), "the logs are outputs");
    p.fresh_once("narrow exclusion");
}

#[test]
fn a_computed_launch_respects_root_and_nested_fastignore_rules() {
    // The wrapper chooses a program at run time, so every file counts.
    let p = Project::cargo(&format!("{CARGO}    wrap: [./tool]\n"));
    let tool = "#!/bin/sh\ntool=true\n\"$tool\"\n\"$@\"\n";
    crate::common::write_script(&p.root().join("tool"), tool);
    p.write(".gitignore", "/target\n/logs/\n/data/logs/\n/data/other/\n");
    p.write(".fastignore", "/logs\n");
    p.write("data/.fastignore", "/other/\n");
    p.write("logs/a", "one");
    p.write("data/logs/app", "one");
    p.write("data/other/x", "one");
    commit(p.root(), "committed filters");
    p.fresh_once("initial");
    p.write("logs/a", "two");
    p.write("data/other/x", "two");
    p.reused("both outputs");
    p.write("data/logs/app", "two");
    p.fresh_once("nested input");
    p.write("data/.fastignore", "/other/\n# comment\n");
    p.fresh("dirty rules");
    p.fresh("still dirty");
    commit(p.root(), "different rule bytes");
    p.fresh_once("committed rules");
    super::git(p.root(), &["rm", "-q", "data/.fastignore"]);
    p.fresh("staged deletion");
    p.fresh("still staged");
    commit(p.root(), "count this nested directory again");
    p.fresh_once("removed rules");
}

#[test]
fn a_late_pass_warns_on_the_fresh_run_and_can_be_reused() {
    let project = Project::custom(&format!("{CUSTOM}    report: junit\n    case-limit: 1s\n"));
    let script = r#"echo '<testsuite><testcase name="late" time="1.25"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>' > "$FASTGATE_JUNIT""#;
    project.write("note", &format!("{}{script}\n", super::NOTE));
    commit(project.root(), "a passing report above its case limit");
    let report = project.fresh_once("a late pass");
    assert!(
        report["diagnostics"].to_string().contains("FG6011"),
        "{report}"
    );
    let out = project
        .sample
        .kept_command()
        .args(["run", "--no-cache", "--agent", CHECK])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("warning FG6011  ") && text.contains("late"),
        "{text}"
    );
}
