use super::{LIMITS, project, run, write};
use fastgate_base::test_git::git;
use fastgate_workspace::config::InspectLevel;
use std::fs;
use std::path::Path;

#[test]
fn siblings_at_any_depth_count_tracked_and_new_files_but_skip_exceptions_and_deletions() {
    let dir = project(&[
        ("apps/x/crates/y/Cargo.toml", "not valid data"),
        ("apps/removed/Cargo.toml", ""),
        ("apps/x/vendor/lib/Cargo.toml", ""),
        (".gitignore", "apps/ignored/\n"),
    ]);
    let root = dir.path();
    git(root, &["add", "apps"]);
    fs::remove_file(root.join("apps/removed/Cargo.toml")).unwrap();
    write(root, "apps/x/Cargo.toml", "");
    write(root, "apps/x/clippy.toml", "");
    write(root, "apps/ignored/Cargo.toml", "");
    let text = format!("{LIMITS}\n  except: [{{ path: 'apps/**/vendor/**', reason: outside }}]");
    let result = run(root, &text);
    let row = &result.counts[0];
    assert_eq!(
        (row.places, row.excepted, row.broken, row.missed),
        (2, 1, 1, 0)
    );
    assert!(result.unread.is_empty());
    let finding = &result.findings[0];
    assert_eq!(finding.level, InspectLevel::Hint);
    assert_eq!(finding.at.file, Path::new("apps/x/crates/y/Cargo.toml"));
    assert!(finding.says.contains("apps/x/crates/y/clippy.toml"));
}

#[cfg(unix)]
#[test]
fn a_link_can_supply_a_name_but_never_data_and_only_relevant_folders_are_named() {
    use std::os::unix::fs::symlink;
    let dir = project(&[
        ("apps/x/Cargo.toml", ""),
        ("apps/x/AGENTS.md", ""),
        ("apps/x/clippy.toml", ""),
        ("real/list.json", r#"{"id":"one"}"#),
    ]);
    let root = dir.path();
    symlink("AGENTS.md", root.join("apps/x/CLAUDE.md")).unwrap();
    let report = run(root, LIMITS);
    assert!(report.findings.is_empty() && report.unread.is_empty());

    symlink("../real", root.join("apps/extra")).unwrap();
    symlink("real", root.join("unrelated")).unwrap();
    let report = run(root, &LIMITS.replace("./clippy.toml", "./CLAUDE.md"));
    assert_eq!(report.counts[0].places, 1);
    assert!(report.findings.is_empty());
    assert_eq!(report.unread.len(), 1);
    assert_eq!(report.unread[0].file, "apps/extra");
    assert!(!report.unread[0].blocking);

    symlink("real/list.json", root.join("alias.json")).unwrap();
    let rule = "list:
  why: each entry needs a guide
  for-each: { file: alias.json, value: id, reads: '<id>' }
  needs: [docs/<id>.md]";
    let report = run(root, rule);
    assert_eq!(report.counts[0].places, 0);
    assert!(report.findings.is_empty());
    assert_eq!(report.unread[0].file, "alias.json");
    assert!(report.unread[0].blocking);
}

#[test]
fn a_submodule_blocks_a_required_path_but_only_informs_a_search() {
    let dir = project(&[("apps/x/Cargo.toml", ""), ("apps/x/clippy.toml", "")]);
    let root = dir.path();
    git(root, &["add", "apps"]);
    git(root, &["commit", "-qm", "sample"]);
    let id = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            &id,
            "apps/lib",
        ],
    );
    fs::create_dir(root.join("apps/lib")).unwrap();
    let report = run(root, LIMITS);
    assert_eq!(report.counts[0].places, 1);
    assert_eq!(report.unread[0].file, "apps/lib");
    assert!(!report.unread[0].blocking);
    let report = run(root, &LIMITS.replace("./clippy.toml", "apps/lib/guide.md"));
    assert!(report.findings.is_empty());
    assert_eq!(report.unread.len(), 1);
    assert!(report.unread[0].blocking);
}
