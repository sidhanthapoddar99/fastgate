//! An output declaration can explain a changed program. It cannot
//! establish who changed it or which other commands might read it.
use super::*;

const PROGRAM: &str = "scratch/rust/debug/helper.wasm";
const OWNER: &str = "declared as target-dir by `builder`";

fn fixture(preparation: bool, extra: &str) -> Sample {
    let edit = format!("echo new >> {PROGRAM}");
    let s = project("", if preparation { &edit } else { "true" });
    if !preparation {
        s.write("check", &format!("{edit}\n"));
    }
    s.write(PROGRAM, "old");
    s.write(".gitignore", "/scratch/rust/\n/watched/\n/published/\n");
    s.write("Cargo.toml", "[package]\nname='fixture'\nversion='0.1.0'\n");
    s.write("src/lib.rs", "");
    s.write("scratch/.fastignore", "/unused/\n");
    let body = common::project_text(s.dir.path().join("fastgate.toml")).unwrap();
    s.write("fastgate.toml", &format!(
        "{body}\n[target.builder]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'\ntarget-dir='scratch/rust'\n{extra}"
    ));
    common::commit(
        s.dir.path(),
        "a program under an unselected target's build folder",
    );
    s
}

fn changed(s: &Sample) -> String {
    let (doc, out) = s.json(&["run", "--cache", "a"]);
    assert_eq!(code(&out), 0, "{doc}");
    let warning = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG6038")
        .unwrap_or_else(|| panic!("{doc}"));
    let text = warning["cause"].as_str().unwrap();
    let why = &common::target(&doc, "a")["cache"]["why"];
    assert!(!why.as_str().unwrap().contains("a verified pass was stored"));
    let (saved, out) = s.json(&["why", "a"]);
    assert_eq!(code(&out), 0);
    assert_eq!(saved["explanation"]["cache"]["why"], *why, "{saved}");
    for line in [text, why.as_str().unwrap()] {
        assert!(line.contains(PROGRAM) && line.contains(OWNER), "{line}");
        assert!(line.contains("needs") && line.contains("reads"), "{line}");
        assert!(!line.contains("written by"), "{line}");
    }
    text.to_owned()
}

#[test]
fn a_program_change_during_preparation_names_the_declaration() {
    let s = fixture(true, "");
    let remedy = blocked(&s, PROGRAM);
    assert!(
        remedy.contains(OWNER) && remedy.contains(PROGRAM),
        "{remedy}"
    );
    assert!(
        remedy.contains("needs") && remedy.contains("reads"),
        "{remedy}"
    );
    assert!(remedy.contains("scratch/.fastignore"), "{remedy}");
}

#[test]
fn a_program_change_during_the_test_names_the_declaration() {
    let s = fixture(false, "");
    let text = changed(&s);
    assert!(text.contains("scratch/.fastignore"), "{text}");
}

#[test]
fn an_opt_in_reader_suppresses_the_exclusion() {
    let s = fixture(
        false,
        &format!(
            "[target.other]\nboundary='fixture'\nselection='opt-in'\nrunner='command'\ncommand=['sh','check']\nreads=['{PROGRAM}']\n"
        ),
    );
    let text = changed(&s);
    assert!(!text.contains(".fastignore"), "{text}");
}

#[test]
fn a_shared_directory_has_no_unique_declaration() {
    for dir in ["scratch/rust", "scratch", "scratch/rust/debug"] {
        let s = fixture(
            true,
            &format!(
                "[target.second]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'\ntarget-dir='{dir}'\n"
            ),
        );
        let text = blocked(&s, PROGRAM);
        assert!(!text.contains("declared as target-dir"), "{text}");
    }
}

#[test]
fn a_kept_program_gets_a_declaration_but_no_exclusion() {
    let s = fixture(false, "");
    s.write("scratch/.fastignore", "!/rust/debug/helper.wasm\n");
    common::commit(s.dir.path(), "keep a published program");
    assert!(!changed(&s).contains(".fastignore"));
}

#[test]
fn the_declaration_masks_a_protected_target_name() {
    let s = fixture(true, "");
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE, ("ACCESS_TOKEN", "builder")],
    );
    assert_eq!(code(&out), 3, "{doc}");
    let note = &common::target(&doc, "a")["cache"]["preparation"];
    let remedy = note["remedy"].as_str().unwrap();
    assert!(
        remedy.contains("declared as target-dir by") && !remedy.contains("builder"),
        "{note}"
    );
}

#[test]
fn nested_target_dirs_do_not_justify_excluding_the_outer_tree() {
    let s = fixture(
        true,
        "[target.second]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'\ntarget-dir='scratch/rust/release'\n",
    );
    let text = blocked(&s, PROGRAM);
    assert!(!text.contains(".fastignore"), "{text}");
}

#[test]
fn ignoring_the_unused_build_tree_still_keys_the_published_file() {
    let s = fixture(true, "");
    let text = blocked(&s, PROGRAM);
    assert!(
        text.contains("add `/rust/` to `scratch/.fastignore`"),
        "{text}"
    );
    s.write("scratch/.fastignore", "/rust/\n");
    common::commit(
        s.dir.path(),
        "exclude the unused build tree beside the published file",
    );
    run(&s, 0);
    assert!(names(&run(&s, 0), "steps").is_empty());
    s.write("published/app", "bad\n");
    assert_eq!(run(&s, 1)["cases"]["failed"], 2);
}

#[test]
fn an_implicit_reader_still_runs_after_the_program_changes() {
    for computed in [false, true] {
        let s = fixture(false, "");
        let command = if computed {
            "tool=grep; \"$tool\""
        } else {
            "grep"
        };
        s.write("check", &format!("{command} -q old {PROGRAM}\n"));
        common::commit(
            s.dir.path(),
            "use an ignored program without declaring a read",
        );
        run(&s, 0);
        assert!(names(&run(&s, 0), "steps").is_empty());
        s.write(PROGRAM, "new");
        assert_eq!(run(&s, 1)["cases"]["failed"], 2);
    }
}

#[test]
fn a_protected_program_cannot_supply_a_declaration_or_hint() {
    let s = fixture(false, "");
    let (doc, out) = s.json_env(&["run", "--cache", "a"], &[("ACCESS_TOKEN", "helper.wasm")]);
    assert_eq!(code(&out), 0, "{doc}");
    let warning = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG6038")
        .unwrap();
    let (saved, out) = s.json(&["why", "a"]);
    assert_eq!(code(&out), 0);
    for note in [warning, &saved["explanation"]["cache"]["why"]] {
        let text = note.to_string();
        assert!(text.contains("protected"), "{text}");
        for hidden in ["helper.wasm", "target-dir", ".fastignore"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
}

#[test]
fn an_unselected_native_check_resolves_its_tool_from_the_unit_root() {
    for (root, tool, operand, offer) in [
        (".", "scratch/rust/debug/oxlint", "src", false),
        ("scratch", "rust/debug/oxlint", "src", false),
        ("tools", "rust/debug/oxlint", "src", true),
        (".", "tools/oxlint", "./src", true),
        ("scratch", "oxlint", "./rust/debug", false),
    ] {
        let s = fixture(
            true,
            &format!(
                "[target.javascript]\nboundary='fixture'\nrunner='oxlint'\nrung='lint'\nversion='1.95.0'\nroot='{root}'\npaths=['{operand}']\nexecutable='{tool}'\n"
            ),
        );
        s.write(&format!("{root}/{tool}"), "tool");
        s.write(&format!("{root}/src/main.ts"), "export {{}};");
        common::commit(s.dir.path(), "a check uses a program relative to its root");
        let remedy = blocked(&s, PROGRAM);
        assert!(remedy.contains(OWNER), "{remedy}");
        assert_eq!(
            remedy.contains("scratch/.fastignore"),
            offer,
            "{root}/{operand}: {remedy}"
        );
    }
}
