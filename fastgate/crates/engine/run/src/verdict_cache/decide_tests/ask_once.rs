//! Asking mise and rustup once for folders that share the same deciding config files.

mod more;

use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

pub(super) fn write_exec(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake mise that walks upward from `pwd` for `mise.toml`, logs each subcommand to `calls`,
/// and picks tool folder A (root) or B (when the nearest `mise.toml` mentions `sub`).
pub(super) fn fake_mise(at: &Path) -> (PathBuf, PathBuf) {
    for folder in ["bin", "shims", "a/bin", "b/bin"] {
        fs::create_dir_all(at.join(folder)).unwrap();
    }
    write_exec(&at.join("a/bin/tool"), "#!/bin/sh\nexit 0\n");
    write_exec(&at.join("b/bin/tool"), "#!/bin/sh\nexit 0\n");
    let calls = at.join("mise.calls");
    let script = format!(
        r#"#!/bin/sh
echo "$1" >> '{calls}'
d="$PWD"
found=""
while [ "$d" != "/" ]; do
  if [ -f "$d/mise.toml" ]; then
    found="$d/mise.toml"
    break
  fi
  d=$(dirname "$d")
done
mode="root"
dir='{a}'
if [ -n "$found" ] && grep -q 'sub' "$found"; then
  mode="sub"
  dir='{b}'
fi
case "$1" in
  bin-paths) printf '%s\n' "$dir" ;;
  config)
    if [ -n "$found" ]; then
      printf '[{{"path":"%s","tools":["rust"]}}]\n' "$found"
    else
      printf '[]\n'
    fi
    ;;
  env) printf '{{"MODE":"%s","PWD_SEEN":"%s","SECRET_TOKEN":"super-secret-mise-token"}}\n' "$mode" "$PWD" ;;
  which) printf '%s/%s\n' "$dir" "$2" ;;
  ls) printf '{{"tool":[{{"version":"%s"}}]}}\n' "$mode" ;;
  *) exit 1 ;;
esac
"#,
        calls = calls.display(),
        a = at.join("a/bin").display(),
        b = at.join("b/bin").display(),
    );
    write_exec(&at.join("bin/mise"), &script);
    std::os::unix::fs::symlink(at.join("bin/mise"), at.join("shims/tool")).unwrap();
    (at.join("shims"), calls)
}

pub(super) fn count_calls(log: &Path, subcommand: &str) -> usize {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == subcommand)
        .count()
}

/// The host's `PATH` without its own mise, which would be asked beside the fake one and knows
/// nothing of the test's folders.
fn host_without_mise() -> String {
    let host = crate::verdict_cache::test_path::host();
    let folders = std::env::split_paths(&host)
        .filter(|folder| !folder.join("mise").exists() && !folder.ends_with("mise/shims"));
    let kept = std::env::join_paths(folders).unwrap();
    kept.into_string().unwrap()
}

pub(super) fn mise_checkout_with_root(
    root_mise: &str,
    folders: &[&str],
    extra_mise: &[(&str, &str)],
) -> (Checkout, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (shims, calls) = fake_mise(&dir.path().join("mise"));
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("mise.toml"), root_mise).unwrap();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    fs::write(root.join(".fastgate/fastgate.yaml"), "").unwrap();
    let mut boundary = String::from("paths: ['**']\ncustom:\n");
    let mut names = Vec::new();
    for (i, folder) in folders.iter().enumerate() {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("f.txt"), format!("{i}\n")).unwrap();
        boundary.push_str(&format!(
            "  t{i}:\n    type: test\n    run: ['tool']\n    root: '{folder}'\n    reads: ['{folder}/**']\n"
        ));
        names.push(format!("all.t{i}"));
    }
    for (rel, body) in extra_mise {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    fs::write(root.join(".fastgate/boundaries/all.yaml"), boundary).unwrap();
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let checkout = Checkout {
        names,
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        env: BTreeMap::from([(
            "PATH".to_owned(),
            format!("{}:{}", shims.display(), host_without_mise()),
        )]),
        loaded,
        dir,
    };
    (checkout, calls)
}

pub(super) fn mise_checkout(folders: &[&str], extra_mise: &[(&str, &str)]) -> (Checkout, PathBuf) {
    mise_checkout_with_root(
        "[tools]\nrust = \"1.85\"\n[env]\nMODE = \"root\"\n",
        folders,
        extra_mise,
    )
}

#[test]
fn many_folders_under_one_mise_file_ask_mise_once() {
    let folders = [
        "pkgs/p0", "pkgs/p1", "pkgs/p2", "pkgs/p3", "pkgs/p4", "pkgs/p5", "pkgs/p6", "pkgs/p7",
    ];
    let (c, calls) = mise_checkout(&folders, &[]);
    let languages = Languages::new();
    let claim = c.claim("look-many");
    let mut run = c.run(&c.home, &claim, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&c.asked(&c.names));
    assert_eq!(
        decided.snapshots.len(),
        folders.len(),
        "{:?}",
        run.decisions
            .values()
            .map(|(_, note)| &note.why)
            .collect::<Vec<_>>()
    );
    assert_eq!(count_calls(&calls, "bin-paths"), 1, "bin-paths asked once");
    assert_eq!(count_calls(&calls, "config"), 1, "config ls asked once");
    assert_eq!(count_calls(&calls, "env"), 1, "env --json asked once");
}

#[test]
fn a_folder_with_its_own_mise_toml_gets_its_own_answer() {
    let folders = ["pkgs/a", "pkgs/b", "pkgs/c", "pkgs/own"];
    let own = (
        "pkgs/own/mise.toml",
        "[tools]\nrust = \"1.86\"\n[env]\nMODE = \"sub\"\n",
    );
    let (c, calls) = mise_checkout(&folders, &[own]);
    let languages = Languages::new();
    let claim = c.claim("look-own");
    let mut run = c.run(&c.home, &claim, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&c.asked(&c.names));
    assert_eq!(decided.snapshots.len(), 4);
    assert_eq!(count_calls(&calls, "bin-paths"), 2, "root + pkgs/own only");
    assert_eq!(count_calls(&calls, "config"), 2, "root + pkgs/own only");
    assert_eq!(count_calls(&calls, "env"), 2, "root + pkgs/own only");
    assert_ne!(decided.snapshots["all.t0"], decided.snapshots["all.t3"]);
}

#[test]
fn a_mise_file_that_appears_between_two_runs_gets_a_new_answer() {
    let folders = ["pkgs/a", "pkgs/sub/leaf"];
    let (c, calls) = mise_checkout(&folders, &[]);
    let languages = Languages::new();
    let names = ["all.t0", "all.t1"];
    let names_owned: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
    let asked = c.asked(&names_owned);

    let claim1 = c.claim("run-1");
    let mut run1 = c.run(&c.home, &claim1, &languages);
    let decided1 = run1.decide_all(&asked);
    assert_eq!(decided1.snapshots.len(), 2);
    assert_eq!(count_calls(&calls, "bin-paths"), 1);
    let report = passing_report(&names);
    for name in names {
        run1.mark(name, Mark::Start);
    }
    let finished = run1.finish(&report, Ok(()));
    assert!(
        finished.notes["all.t1"]
            .why
            .contains("a verified pass was stored"),
        "{:?}",
        finished.notes["all.t1"]
    );

    fs::write(
        c.loaded.root.join("pkgs/sub/mise.toml"),
        "[tools]\nrust = \"1.86\"\n[env]\nMODE = \"sub\"\n",
    )
    .unwrap();
    let claim2 = c.claim("run-2");
    let mut run2 = c.run(&c.home, &claim2, &languages);
    let decided2 = run2.decide_all(&asked);
    assert!(
        !decided2.reused.contains_key("all.t1"),
        "all.t1 must not reuse after pkgs/sub/mise.toml appeared"
    );
}
