//! `fastgate config migrate --global`: the settings of this computer.

use super::{RELEASED, old_project, report, text};
use crate::common::{stderr, stdout, write};

#[test]
fn the_settings_of_the_computer_move_and_the_old_file_stays_under_another_name() {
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
    assert!(!home.path().join("fastgate.toml").exists());
    assert_eq!(text(home.path(), "fastgate.toml.old"), old);
    assert_eq!(global(&["--check"]).1, Some(0));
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
