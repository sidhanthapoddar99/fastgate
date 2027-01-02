//! How the tool starts: a check binds the program, its launcher and what lies behind them.

use super::{RUFF, fixture, starts_with};
use crate::common::{code, git, write_script};
use std::fs;

#[test]
fn a_live_version_probe_detects_a_changed_payload_behind_the_same_elf() {
    let sample = fixture();
    let root = sample.dir.path();
    let support = root.join(".git-fixture-home");
    fs::create_dir(&support).unwrap();
    let source = support.join("shim.c");
    fs::write(
        &source,
        r#"#include <unistd.h>
int main(int argc, char **argv) {
    (void)argc;
    execv("../.git-fixture-home/payload", argv);
    return 127;
}
"#,
    )
    .unwrap();
    assert!(
        std::process::Command::new("cc")
            .arg(source)
            .arg("-o")
            .arg(root.join("app/ruff"))
            .status()
            .unwrap()
            .success()
    );
    starts_with(&sample, "./ruff");
    git(root, &["add", "app/ruff", ".fastgate"]);
    git(root, &["commit", "-qm", "configure a native proxy"]);
    let payload = support.join("payload");
    write_script(&payload, &format!("#!/bin/sh\n{RUFF}"));
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (green, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 0, "{green}");
    write_script(
        &payload,
        &format!("#!/bin/sh\n{}", RUFF.replace("0.17.6", "0.17.5")),
    );
    let (red, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{red}");
    assert!(red.to_string().contains("FG9003"), "{red}");
}

#[test]
fn the_launcher_cannot_change_between_its_version_probe_and_first_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let launcher = outside.path().join("launcher");
    let replacement = outside.path().join("replacement");
    write_script(
        &replacement,
        "#!/bin/sh\nprintf 'new launcher used' > ../.git/calls.log\nexec sh \"$@\"\n",
    );
    write_script(
        &launcher,
        &format!(
            r#"#!/bin/sh
if [ "$2" = --version ]; then
    sh "$@"
    mv '{}' "$0"
    exit 0
fi
exec sh "$@"
"#,
            replacement.display()
        ),
    );
    starts_with(&sample, &format!("'{}', ./ruff", launcher.display()));
    git(root, &["add", ".fastgate"]);
    git(root, &["commit", "-qm", "configure an external launcher"]);
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    let (report, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{report}");
    assert!(report.to_string().contains("FG9013"), "{report}");
    let calls = fs::read_to_string(root.join(".git/calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.ends_with(" --version\n"), "{calls}");
}

#[test]
fn a_linked_package_payload_is_bound_even_when_realpath_leaves_node_modules() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let package = outside.path();
    let payload = package.join("payload");
    fs::write(
        package.join("package.json"),
        r#"{"name":"fixture-tool","bin":{"ruff":"./ruff"}}"#,
    )
    .unwrap();
    fs::write(&payload, "original\n").unwrap();
    let native = RUFF.replace(
        "echo 'ruff 0.17.6'",
        &format!("echo changed > '{}'; echo 'ruff 0.17.6'", payload.display()),
    );
    fs::write(package.join("ruff"), native).unwrap();
    let installed = root.join("app/node_modules/.bin");
    fs::create_dir_all(&installed).unwrap();
    std::os::unix::fs::symlink(package.join("ruff"), installed.join("ruff")).unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\nnode_modules/\n",
    )
    .unwrap();
    starts_with(&sample, "sh, ./node_modules/.bin/ruff");
    fs::write(root.join("app/a.py"), "edited\n").unwrap();

    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert_eq!(fs::read_to_string(payload).unwrap(), "changed\n");
}

#[test]
fn a_replaced_launcher_ancestor_invalidates_the_check() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for (dir, text) in [
        ("active/launcher", "old"),
        ("alternate/launcher", "changed"),
    ] {
        fs::create_dir_all(home.join(dir)).unwrap();
        fs::write(home.join(dir).join("policy"), text).unwrap();
    }
    let launcher = home.join("active/launcher/run");
    write_script(
        &launcher,
        &format!(
            r#"#!/bin/sh
case " $* " in
  *" --show-files "*)
    mv '{home}/active' '{home}/retired'
    mv '{home}/alternate' '{home}/active'
    grep -q changed '{home}/active/launcher/policy' || exit 9
    touch ../.git/launcher.used
    ;;
esac
exec sh "$@"
"#,
            home = home.display(),
        ),
    );
    starts_with(&sample, &format!("'{}', ./ruff", launcher.display()));
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();

    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/launcher.used").exists());
    assert_eq!(
        fs::read_to_string(home.join("active/launcher/policy")).unwrap(),
        "changed"
    );
}
