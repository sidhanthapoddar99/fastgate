//! A check whose files changed while it ran has not run, also when they look the same afterwards.

use super::ruff_project;
use crate::common::{self, Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

#[test]
fn restoring_bytes_or_replacing_with_identical_bytes_cannot_certify_a_check() {
    for state in ["restored", "replaced"] {
        let p = ruff_project();
        p.set(
            "fake.sh",
            r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *)
    cp -p pkg/a.py saved.py
    case "$(cat state)" in
      restored)
        printf 'temporary clean input\n' > pkg/a.py
        cat saved.py > pkg/a.py
        touch -r saved.py pkg/a.py
        ;;
      replaced)
        mv saved.py pkg/a.py
        ;;
    esac
    echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2; echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2; echo '[]'
    ;;
esac
"#,
        );
        p.set("state", state);
        let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
        assert_eq!(r.status(), Status::NotRun, "{state}: {:?}", r.problems());
        assert_eq!(codes(&r), ["FG9013"], "{state}");
        assert_eq!(
            std::fs::read_to_string(p.root().join("app/pkg/a.py")).expect("file"),
            "x = 1\n"
        );
    }
}

#[test]
fn replacing_a_directory_and_its_inputs_is_detected_by_the_file_stat() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *) mv pkg old; mkdir pkg; cp -p old/a.py pkg/a.py; echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2; echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2; echo '[]' ;;
esac
"#,
    );
    let result = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9013"]);
}

#[test]
fn an_in_place_edit_to_a_tracked_import_outside_the_operands_is_not_run() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "import helper"),
            ("app/helper.py", "x = 1"),
        ],
    );
    let native = common::fake(Tool::Mypy);
    p.set("fake.sh", &native.replace(
        "echo \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
        "printf 'y' | dd of=helper.py bs=1 count=1 conv=notrunc status=none\necho \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
    ));
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(
        std::fs::read_to_string(p.root().join("app/helper.py")).expect("import"),
        "y = 1"
    );
    assert_eq!(result.status(), Status::NotRun, "{:?}", result.problems());
    assert_eq!(codes(&result), ["FG9013"]);
}

#[test]
fn a_version_probe_cannot_change_a_native_only_selected_input() {
    let p = ruff_project();
    p.set("ignored.py", "bad = 1\n");
    let fake = common::fake(Tool::Ruff).replace(
        "then cat version.txt",
        "then printf 'x = 1\\n' > ignored.py; cat version.txt",
    );
    p.set("fake.sh", &fake);
    let result = p.run(&p.unit(Tool::Ruff, &["ignored.py"], &[]));
    assert_eq!(
        std::fs::read_to_string(p.root().join("app/ignored.py")).expect("file"),
        "x = 1\n"
    );
    assert_eq!(result.status(), Status::NotRun, "{:?}", result.problems());
    assert_eq!(codes(&result), ["FG9013"]);
}
