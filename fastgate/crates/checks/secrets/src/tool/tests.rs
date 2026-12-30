mod fixture;
mod index;
mod left_out;
mod places;
mod whole;

use super::*;
use crate::{Base, Level, Secrets, Sure, Verdict};
use fastgate_base::test_git::git;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
use fixture::{Project, answer, hit};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn a_key_never_reaches_the_report_or_its_debug_text() {
    let project = Project::new();
    let key = format!("made-up-{}", "0123abcd".repeat(4));
    let mut found = hit("a\nb", 3, "high", "a");
    found["rule_id"] = json!("rule\u{1b}[31m");
    found["description"] = json!("test\u{7} key");
    for field in ["value", "full", "line", "context"] {
        found["match"][field] = json!(key);
    }
    found["match"]["captures"] = json!({ "key": key });
    found["attributes"] = json!({ "git.message": key });
    project.answer(answer(vec![found]));
    let report = project.check(&Secrets::default());
    let debug = format!("{report:?}");
    let text = serde_json::to_string(&report).unwrap();
    assert!(!debug.contains(&key) && !text.contains(&key));
    let finding = &report.findings[0];
    assert_eq!(finding.rule, "rule");
    assert_eq!(finding.what, "test key");
    assert_eq!(finding.path, "ab");
    assert_eq!(report.verdict, Verdict::Passed);
}

#[test]
fn the_display_masks_a_key_in_the_file_name_but_exclusions_use_the_original() {
    let project = Project::new();
    let key = "ab12".repeat(4);
    let path = format!("files/{key}.txt");
    fs::create_dir(project.root.join("files")).unwrap();
    fs::write(project.root.join(&path), b"binary\0").unwrap();
    let mut found = hit(&path, 1, "high", "d");
    found["match"]["value"] = json!(key);
    let mut other = hit(&path, 2, "high", "e");
    other["match"] = json!({});
    project.answer(answer(vec![found, other]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 2);
    assert_eq!(report.binary, ["files/….txt"]);
    for finding in &report.findings {
        assert_eq!(finding.path, "files/….txt");
    }
    assert!(!format!("{report:?}").contains(&key));
    assert!(!serde_json::to_string(&report).unwrap().contains(&key));
    let excluded = project.check(&settings_excluding(&project, &path));
    assert_eq!(excluded.excluded, 2);
    assert!(excluded.findings.is_empty());
}

#[test]
fn a_short_match_leaves_the_path_alone() {
    let project = Project::new();
    let mut found = hit("app/settings.py", 1, "high", "d");
    found["match"]["value"] = json!("app");
    project.answer(answer(vec![found]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.less_sure[0].path, "app/settings.py");
}

#[test]
fn the_tool_gets_the_offline_arguments_and_no_rule_or_validation_overrides() {
    const TEST: &str = "the_tool_gets_the_offline_arguments_and_no_rule_or_validation_overrides";
    if std::env::var_os("FG_TEST_TOOL_SETTINGS").is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg(format!("tool::tests::{TEST}"))
            .arg("--exact")
            .env("FG_TEST_TOOL_SETTINGS", "1")
            .env("BETTERLEAKS_VALIDATE", "true")
            .env("BETTERLEAKS_CONFIG_TOML", "overridden")
            .env("GITLEAKS_CONFIG", "overridden");
        let result = launch::output(&mut child).unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let project = Project::new();
    project.answer(answer(vec![]));
    assert_eq!(project.check(&Secrets::default()).verdict, Verdict::Passed);
    let names = project.read("names");
    assert!(!names.contains("BETTERLEAKS_") && !names.contains("GITLEAKS_"));
    let args = project.read("args").lines().collect::<Vec<_>>().join(" ");
    let expected = "stdin --git-diff --output=- --exit-code=0 --validate=false \
                    --analyze=false --no-allow-signatures --no-banner --no-color --log-level=error \
                    --match-context=-150C,+8000C";
    assert_eq!(args, expected);
}

#[test]
fn a_missing_failed_silent_or_late_tool_never_passes() {
    let project = Project::new();
    let rules = Secrets::default();
    let missing = project.check(&rules);
    assert_eq!(missing.verdict, Verdict::Unknown);
    assert!(missing.unknown.unwrap().why.contains("not installed"));
    assert!(program(&project.root, OsStr::new(".:bin:")).is_err());
    project.answer(answer(vec![]));
    for end in ["/bin/cat \"$dir/answer\"\nexit 1", "exit 0"] {
        project.tool(end);
        let report = project.check(&rules);
        assert_eq!(report.verdict, Verdict::Unknown);
        assert!(report.unknown.unwrap().way_out.contains("version 2"));
    }
    project.tool("exec /bin/sleep 30");
    let late = project.scan(&rules, Base::Named("HEAD"), Duration::from_millis(50));
    assert_eq!(late.verdict, Verdict::Unknown);
    assert!(late.unknown.unwrap().why.contains("time"));
}

#[test]
fn a_complete_answer_cannot_pass_when_the_writer_hits_a_closed_pipe() {
    let project = Project::new();
    fs::write(project.root.join("long"), vec![b'x'; 2 << 20]).unwrap();
    let mut document = answer(vec![]);
    document["scan"]["bytes_scanned"] = json!(2 << 20);
    let script = format!("#!/bin/sh\nprintf '%s' '{document}'\n");
    let path = project.bin.join("betterleaks");
    executable::write_for_test(&path, &script, 0o700);
    let report = project.check(&Secrets::default());
    assert_eq!(report.verdict, Verdict::Unknown);
    assert!(report.tool.is_none());
    assert!(report.unknown.unwrap().why.contains("input"));
}

#[test]
fn a_partial_miscounted_or_unfamiliar_report_is_unknown() {
    let project = Project::new();
    for (path, value) in [
        ("/scan/state", json!("incomplete")),
        ("/scan/num_findings", json!(1)),
        ("/schema_version", json!("2")),
    ] {
        let mut document = answer(vec![]);
        *document.pointer_mut(path).unwrap() = value;
        project.answer(document);
        let report = project.check(&Secrets::default());
        assert_eq!(report.verdict, Verdict::Unknown, "{path}");
    }
}

#[test]
fn a_path_alone_needs_no_line_or_fingerprint_but_a_bad_fingerprint_is_unknown() {
    let project = Project::new();
    let mut entry = hit("file", 1, "high", "a");
    entry["location"] = json!({ "path": "sub[1]/file" });
    entry["match"] = json!({});
    let mut excluded = entry.clone();
    excluded["location"]["path"] = json!("sub[1]/fixtures/file");
    project.answer(answer(vec![entry.clone(), excluded]));
    let mut rules = settings(&project);
    rules.level = Level::Fail;
    let report = project.check(&rules);
    assert_eq!(report.verdict, Verdict::Red);
    assert_eq!((report.excluded, report.findings.len()), (1, 1));
    let found = &report.findings[0];
    assert!(found.fingerprint.is_none() && found.line.is_none());
    assert_eq!(found.place.location(&found.path, found.line), "file");
    for bad in [json!("wrong"), json!(null)] {
        entry["match"]["fingerprint"] = bad;
        project.answer(answer(vec![entry.clone()]));
        assert_eq!(project.check(&rules).verdict, Verdict::Unknown);
    }
}

#[test]
fn patches_are_local_to_the_project_and_untracked_files_are_quoted() {
    let project = Project::new();
    let root = &project.root;
    fs::write(root.join("file"), "changed\n").unwrap();
    fs::write(root.join("tracked"), b"abc\0").unwrap();
    git(&project.top, &["add", "--", ":(literal)sub[1]/tracked"]);
    fs::write(project.top.join("outside"), "outside\n").unwrap();
    fs::write(root.join("ignored"), "ignored\n").unwrap();
    symlink("../outside", root.join("link")).unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("a\"\\\t\n雪"), "first\nlast").unwrap();
    fs::write(root.join("binary"), b"abc\0").unwrap();
    let large = fs::File::create(root.join("large")).unwrap();
    large.set_len(11 * 1024 * 1024).unwrap();
    project.answer(answer(vec![]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(report.large, ["large"]);
    assert_eq!(report.binary, ["binary", "tracked"]);
    let input = project.read("input");
    assert!(input.contains("+changed\n"));
    assert!(input.contains("b/sub[1]/empty\nnew file mode 100644\n"));
    assert!(input.contains(r#"+++ "b/sub[1]/a\042\134\011\012\351\233\252""#));
    assert!(input.contains("@@ -0,0 +1,2 @@\n+first\n+last\n\\ No newline at end of file\n"));
    for absent in ["outside", "ignored", "link", "large", "binary"] {
        assert!(!input.contains(absent), "{absent}");
    }
}

#[test]
fn a_lost_git_object_invalidates_even_a_complete_answer() {
    let project = Project::new();
    let blob = git(&project.top, &["rev-parse", "HEAD:sub[1]/file"]);
    let blob = blob.trim();
    let object = project
        .top
        .join(".git/objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    fs::remove_file(object).unwrap();
    fs::write(project.root.join("file"), "another line\n").unwrap();
    project.answer(answer(vec![]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.verdict, Verdict::Unknown);
    assert!(report.unknown.is_some());
}

#[test]
fn no_landing_branch_leaves_history_unknown_even_when_the_files_were_checked() {
    let project = Project::new();
    fs::write(project.root.join("file"), "new\n").unwrap();
    project.answer(answer(vec![hit("file", 1, "high", "b")]));
    let mut rules = Secrets::default();
    for (level, expected) in [(Level::Hint, Verdict::Unknown), (Level::Fail, Verdict::Red)] {
        rules.level = level;
        let report = project.scan(&rules, Base::Landing(None), LIMIT);
        assert_eq!(report.verdict, expected);
        assert!(report.tool.is_some());
        assert_eq!(report.base, None);
        assert!(report.unknown.unwrap().why.contains("uncommitted"));
        assert_eq!(report.findings.len(), 1);
    }
    assert!(project.read("input").contains("+new\n"));
}

fn settings(project: &Project) -> Secrets {
    settings_excluding(project, "fixtures/**")
}

fn settings_excluding(project: &Project, exclude: &str) -> Secrets {
    let main = format!(
        "secrets:
  sure: medium
  exclude: [{exclude}]
  accept:
    - {{ fingerprint: {}, reason: example }}
    - {{ fingerprint: {}, reason: expired, until: 2000-01-01 }}
",
        "a".repeat(64),
        "b".repeat(64)
    );
    test_project::write(
        &project.root,
        &[
            ("fastgate.yaml", &main),
            ("boundaries/suite.yaml", "paths: [t/**]\n"),
        ],
    );
    let options = LoadOptions::files_only(Find::Upward(project.root.clone()));
    load(&options).unwrap().config.secrets
}

#[test]
fn rules_separate_excluded_accepted_expired_and_less_sure_findings() {
    let project = Project::new();
    let mut rules = settings(&project);
    project.answer(answer(vec![
        hit("fixtures/file", 1, "high", "c"),
        hit("a", 1, "high", "a"),
        hit("b", 2, "medium", "b"),
        hit("c", 3, "custom", "d"),
        hit("z", 4, "high", "e"),
    ]));
    for (level, expected) in [(Level::Hint, Verdict::Passed), (Level::Fail, Verdict::Red)] {
        rules.level = level;
        let report = project.check(&rules);
        assert_eq!(report.verdict, expected);
        assert_eq!(report.excluded, 1);
        assert_eq!(report.accepted[0].reason, "example");
        assert_eq!(report.less_sure[0].sure, Sure::Low);
        let open: Vec<_> = report.findings.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(open, ["z", "b"]);
    }
}
