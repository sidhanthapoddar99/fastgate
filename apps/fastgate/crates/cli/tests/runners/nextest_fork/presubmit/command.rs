use crate::common::{self, LIGHT_JOBS, Sample, code, fixture, stdout};
use std::{fs, path::PathBuf, process::Output};

const SMOKE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../scripts/gate/tests/presubmit-smoke.cases"
));
const FULL_ONLY: &str = "fixtures/full.test.ts runs outside smoke";

#[test]
fn ordinary_changes_keep_the_required_command_at_its_exact_smoke_cases() {
    let project = Project::new();
    let mut expected: Vec<_> = SMOKE.lines().collect();
    expected.sort_unstable();
    assert_eq!(expected.len(), 21);
    assert_eq!(project.cases(&project.presubmit("src.rs")), expected);

    common::git(&project.checkout, &["add", "src.rs"]);
    common::git(
        &project.checkout,
        &["commit", "-qm", "edit ordinary source"],
    );
    let landing = project.gate_with_env(
        &["--all"],
        &[
            ("CTL_MERGE", "1"),
            ("FG_LANDING_PRESUBMIT_BASE", &project.base),
            (
                "FG_LANDING_PRESUBMIT_ROOT",
                project.checkout.to_str().unwrap(),
            ),
        ],
    );
    assert_eq!(project.cases(&landing), expected);
    assert!(common::stderr(&landing).contains("fastgate-presubmit-verified"));
}

#[test]
fn wrapper_and_protocol_changes_and_explicit_all_run_the_full_command() {
    let project = Project::new();
    let mut expected: Vec<_> = SMOKE.lines().chain([FULL_ONLY]).collect();
    expected.sort_unstable();
    for path in ["scripts/wrapper.sh", "crates/queue/wire/protocol.rs"] {
        assert_eq!(project.cases(&project.presubmit(path)), expected);
        fs::remove_file(project.checkout.join(path)).unwrap();
    }
    assert_eq!(project.cases(&project.gate(&["--test-all"])), expected);
}

#[test]
fn an_unknown_command_smoke_case_is_refused() {
    let project = Project::new();
    let missing = "fixtures/full.test.ts case was renamed";
    fs::write(
        project.checkout.join("smoke.cases"),
        format!("{SMOKE}{missing}\n"),
    )
    .unwrap();
    let result = project.presubmit("src.rs");
    assert_eq!(
        code(&result),
        3,
        "{}\n{}",
        stdout(&result),
        common::stderr(&result)
    );
    assert!(stdout(&result).contains("FG6020"), "{}", stdout(&result));
    let mut expected: Vec<_> = SMOKE.lines().collect();
    expected.sort_unstable();
    assert_eq!(project.ran_cases(), expected);
}

struct Project {
    sample: Sample,
    _worker: tempfile::TempDir,
    checkout: PathBuf,
    base: String,
}

impl Project {
    fn new() -> Self {
        let sample = crate::analysis::gate::fixture_for_linked_worktree();
        let root = sample.dir.path();
        let path = root.join("fastgate.toml");
        let base_config = fs::read_to_string(&path).unwrap();
        fs::write(path, format!("{base_config}\n{CONFIG}")).unwrap();
        fs::write(root.join(".gitignore"), "/ran.json\n").unwrap();
        fs::write(root.join("smoke.cases"), SMOKE).unwrap();
        fs::write(root.join("known.cases"), format!("{SMOKE}{FULL_ONLY}\n")).unwrap();
        fs::write(root.join("runner.py"), RUNNER).unwrap();
        common::git(root, &["add", "."]);
        common::git(root, &["commit", "-qm", "configure command presubmit"]);
        let worker = tempfile::tempdir_in(root.parent().unwrap()).unwrap();
        let checkout = worker.path().join("checkout");
        common::git(
            root,
            &["worktree", "add", "--detach", checkout.to_str().unwrap()],
        );
        let base = fastgate_git::Repo::open(&checkout)
            .unwrap()
            .head()
            .unwrap()
            .unwrap();
        Self {
            sample,
            _worker: worker,
            checkout,
            base,
        }
    }

    fn presubmit(&self, path: &str) -> Output {
        let changed = self.checkout.join(path);
        fs::create_dir_all(changed.parent().unwrap()).unwrap();
        fs::write(changed, "// changed\n").unwrap();
        self.gate(&["--test-target", "wrapper", "--test-presubmit", &self.base])
    }

    fn gate(&self, extra: &[&str]) -> Output {
        self.gate_with_env(extra, &[])
    }

    fn gate_with_env(&self, extra: &[&str], env: &[(&str, &str)]) -> Output {
        let contract =
            r#"{"name":"wrapper","launch":{"runner":"command","argv":["python3","runner.py"]}}"#;
        let mut args = vec![
            "gate",
            "--json",
            "--no-cache",
            "--max-threads",
            "2",
            "--max-memory",
            "4GiB",
            "--require-test-target",
            contract,
        ];
        args.extend(extra);
        fixture::run(
            &self.checkout,
            &self.sample.home.path().join("fastgate"),
            &args,
            &[&[LIGHT_JOBS], env].concat(),
        )
    }

    fn cases(&self, result: &Output) -> Vec<String> {
        assert_eq!(
            code(result),
            0,
            "{}\n{}",
            stdout(result),
            common::stderr(result)
        );
        self.ran_cases()
    }

    fn ran_cases(&self) -> Vec<String> {
        let witness = self.checkout.join("ran.json");
        let cases = serde_json::from_slice(&fs::read(&witness).unwrap()).unwrap();
        fs::remove_file(witness).unwrap();
        cases
    }
}

const CONFIG: &str = r#"
[target.wrapper]
runner = "command"
command = ["python3", "runner.py"]
owns = ["src.rs", "scripts/**", "crates/**", "*.cases"]

[target.wrapper.presubmit]
smoke = "smoke.cases"
full-paths = ["scripts/**", "crates/queue/wire/**"]
"#;

const RUNNER: &str = r#"
import json, os, sys
from pathlib import Path
from xml.etree.ElementTree import Element, SubElement, ElementTree

known = Path("known.cases").read_text().splitlines()
ran = known
if len(sys.argv) > 1:
    option, manifest = sys.argv[1:]
    assert option == "--presubmit-cases"
    requested = json.loads(Path(manifest).read_text())
    ran = [case for case in known if case in requested]
    report = Element("testsuite")
    for case in ran:
        classname, name = case.split(" ", 1)
        SubElement(report, "testcase", classname=classname, name=name, time="0.001")
    ElementTree(report).write(os.environ["FASTGATE_JUNIT"])
Path("ran.json").write_text(json.dumps(sorted(ran)))
"#;
