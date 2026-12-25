//! `fastgate config migrate --global`: the settings of this computer.

use super::{RELEASED, old_project, report, text};
use crate::common::{stderr, stdout, write};

#[test]
fn the_settings_of_the_computer_move_and_the_old_file_stays_for_fastgate_0_8() {
    let project = old_project();
    let home = tempfile::tempdir().expect("home");
    let old = "[reserve]\ncpu = \"25%\"\n";
    write(home.path(), "fastgate.toml", old);
    let folder = home.path().to_str().expect("path");
    let global = |flags: &[&str]| {
        let args = [&["config", "migrate", "--global", "--json"], flags].concat();
        let (doc, out) = project.json(&args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
        (doc, out.status.code())
    };
    assert_eq!(global(&["--check"]).1, Some(1));
    // `config schema` calls the same place `--home`.
    let args = ["config", "migrate", "--home", "--check", "--json"];
    let (doc, out) = project.json(&args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
    assert_eq!(out.status.code(), Some(1), "{doc}");
    let (doc, code) = global(&["--write"]);
    assert_eq!(code, Some(0), "{doc}");
    let new = text(home.path(), "fastgate.yaml");
    assert!(
        new.contains("reserve:") && new.contains("cpu: 25%"),
        "{new}"
    );
    assert_eq!(global(&["--check"]).1, Some(0));
    // A person changes the new file, and it counts. The old one is only for the older program.
    write(home.path(), "fastgate.yaml", "reserve:\n  cpu: 50%\n");
    let (doc, code) = global(&["--write"]);
    assert_eq!(code, Some(0), "{doc}");
    report(&project, &["--write"], 0);
    let ask = |args: &[&str]| {
        let out = project.run(args, &[RELEASED, ("FASTGATE_CONFIG_DIR", folder)]);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(out.status.code(), Some(0), "{said}");
        said
    };
    let said = ask(&["config", "show"]);
    assert!(said.contains("reserve.cpu = \"50%\""), "{said}");
    assert!(!said.contains("fastgate.toml"), "{said}");
    assert!(ask(&["check"]).contains("fastgate.toml is for fastgate 0.8 only"));
    assert_eq!(text(home.path(), "fastgate.toml"), old);
}

/// The new file says that the computer has moved, so it comes even when no setting needs it.
#[test]
fn old_settings_that_are_gone_stop_nobody_after_the_move() {
    let project = old_project();
    report(&project, &["--write"], 0);
    let home = tempfile::tempdir().expect("home");
    let here = [
        RELEASED,
        ("FASTGATE_CONFIG_DIR", home.path().to_str().expect("path")),
    ];
    write(
        home.path(),
        "fastgate.toml",
        "[general]\ntier = \"heavy\"\n",
    );
    assert_eq!(project.run(&["check"], &here).status.code(), Some(2));
    let out = project.run(&["config", "migrate", "--global", "--write"], &here);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = project.run(&["check"], &here);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

/// fastgate 0.8 put a file into every home that has only comments. It stops nobody, and stays for
/// a fastgate 0.8 that is still in use.
#[test]
fn an_old_file_of_the_computer_that_sets_nothing_is_left_alone() {
    let project = old_project();
    report(&project, &["--write"], 0);
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().to_str().expect("path");
    let here = [RELEASED, ("FASTGATE_CONFIG_DIR", folder)];
    let ask = |args: &[&str]| {
        let out = project.run(args, &here);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        (out.status.code(), said)
    };
    write(
        home.path(),
        "fastgate.toml",
        "# [reserve]\n# cpu = \"25%\"\n",
    );
    for new in [None, Some("# reserve:\n#   cpu: 25%\n")] {
        if let Some(new) = new {
            write(home.path(), "fastgate.yaml", new);
        }
        let (code, said) = ask(&["check"]);
        assert_eq!(code, Some(0), "{said}");
        assert!(
            !said.contains("FG2060") && !said.contains("FG2057"),
            "{said}"
        );
        let (code, said) = ask(&["config", "migrate", "--global", "--write"]);
        assert_eq!(code, Some(0), "{said}");
        assert!(said.contains("there is nothing to do"), "{said}");
        assert!(home.path().join("fastgate.toml").exists());
    }
    std::fs::remove_file(home.path().join("fastgate.yaml")).expect("delete");
    write(home.path(), "fastgate.toml", "[reserve]\ncpu = \"25%\"\n");
    let (code, said) = ask(&["check"]);
    assert!(code == Some(2) && said.contains("FG2060"), "{said}");
}
