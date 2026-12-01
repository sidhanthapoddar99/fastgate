//! Exercise the installed typecheck command on the same disposable fixture as the engine.

use super::{Case, Key, keys};
use fast_gate_lint::Finding;
use fast_gate_parity::studio::{isolated, isolated_fast_gate};
use fast_gate_parity::{reference, scratch::Scratch};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) struct Check {
    bin: PathBuf,
    home: tempfile::TempDir,
    base: String,
}

impl Check {
    pub(super) fn prepare(case: &Case, scratch: &Scratch) -> Option<Self> {
        let bin = PathBuf::from(std::env::var_os("FASTGATE_PARITY_TYPECHECK_BIN")?);
        assert!(
            bin.is_absolute() && bin.is_file(),
            "use an absolute typecheck binary path"
        );
        let home = tempfile::tempdir().expect("private typecheck fixture home");
        let settings = home.path().join("fast-gate");
        fs::create_dir(&settings).expect("private fast-gate settings");
        fs::write(
            settings.join("config.toml"),
            "[reserve]\ndisk-floor = '40GiB'\n",
        )
        .expect("fixture reserve for the account queue");
        let root = scratch.root();
        let list = home.path().join("files");
        let paths = scratch.files().join("\0");
        fs::write(&list, format!("{paths}\0")).expect("write paths to stage");
        git(root, home.path(), &["init", "-q", "-b", "parity"]);
        // Studio ignores these installed directories. The disposable fixture puts links
        // at the same paths, so its Git inventory needs to ignore the links as files.
        let excluded = case
            .links
            .iter()
            .map(|name| format!("/{name}\n"))
            .collect::<String>();
        fs::write(root.join(".git/info/exclude"), excluded).expect("exclude installed links");
        git(
            root,
            home.path(),
            &[
                "--literal-pathspecs",
                "add",
                "--force",
                "--pathspec-file-nul",
                "--pathspec-from-file",
                list.to_str().expect("path list filename"),
            ],
        );
        commit(root, home.path(), "fixture sources");
        let base = git(root, home.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        fs::write(root.join("fast-gate.toml"), config(case)).expect("write typecheck unit");
        git(root, home.path(), &["add", "--", "fast-gate.toml"]);
        commit(root, home.path(), "configure the typecheck");
        Some(Self { bin, home, base })
    }

    pub(super) fn agrees(&self, case: &Case, root: &Path, want: &[Key]) {
        let mut command = isolated_fast_gate(
            self.bin.to_str().expect("UTF-8 binary path"),
            self.home.path(),
        );
        for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .current_dir(root)
            .env("FASTGATE_HOME", self.home.path().join("fast-gate"))
            .args([
                "typecheck",
                "--changed",
                &self.base,
                case.unit.name,
                "--json",
            ]);
        let expected = i32::from(!want.is_empty());
        let label = format!("{} CLI typecheck", case.unit.name);
        let out = reference::capture(&mut command, &label).expect(&label);
        let doc: serde_json::Value =
            serde_json::from_str(&out.stdout).expect("valid typecheck JSON");
        let codes: Vec<_> = doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                let detail = (d["code"] == "FG9004")
                    .then(|| d["cause"].as_str())
                    .flatten();
                (&d["code"], &d["location"]["key"], detail)
            })
            .collect();
        assert_eq!(out.code, Some(expected), "{label}: {codes:?}");
        assert_eq!(doc["command"], "typecheck", "{label}");
        assert_eq!(doc["base"], self.base, "{label}");
        assert_eq!(doc["base_ref"], self.base, "{label}");
        assert_eq!(doc["exit_code"], expected, "{label}");
        let units = doc["units"].as_array().expect("typecheck units");
        assert_eq!(units.len(), 1, "{label}");
        assert_eq!(units[0]["name"], case.unit.name, "{label}");
        let checked = units[0]["checked"].as_u64().expect("checked source count");
        assert!(checked > 0, "{label}");
        let findings: Vec<Finding> =
            serde_json::from_value(units[0]["findings"].clone()).expect("typecheck findings");
        assert!(
            keys(&findings) == want,
            "{label} differs from Studio's findings"
        );
        let memory = doc["memory_bytes"].as_u64().expect("machine memory grant");
        println!("{label} verified exit {expected}, {checked} sources, {memory} bytes granted");
    }
}

fn config(case: &Case) -> String {
    let spec = &case.unit;
    let paths = serde_json::json!(spec.paths);
    let launcher = serde_json::json!(spec.launcher);
    format!(
        r#"[target.{name}]
rung = "typecheck"
runner = "{tool}"
root = "{root}"
reads = ["{root}/**"]
paths = {paths}
launcher = {launcher}
executable = "{exe}"
version = "{version}"
"#,
        name = spec.name,
        tool = spec.tool.name(),
        root = spec.root,
        exe = spec.executable,
        version = spec.version,
    )
}

fn git(root: &Path, home: &Path, args: &[&str]) -> String {
    let mut command = isolated("git", home);
    command.current_dir(root).args(args);
    reference::run(&mut command, "Git fixture setup", 0)
        .expect("Git fixture setup")
        .stdout
}

fn commit(root: &Path, home: &Path, summary: &str) {
    git(
        root,
        home,
        &[
            "-c",
            "user.name=Fast-gate fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            summary,
        ],
    );
}
