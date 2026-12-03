use super::{RUFF, fixture};
use crate::common::{Sample, code};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::{fs, os::unix::fs::symlink};

#[test]
fn an_unopened_fifo_and_its_alias_do_not_block_publication() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    fs::write(root.join("app/ruff"), plain_tool()).unwrap();
    pipe(&sample);
    symlink("unrelated-control", root.join("control-alias")).unwrap();
    let (doc, output) = sample.json(&["lint", "python", "--no-cache"]);
    assert_eq!(code(&output), 0, "{doc}");
    let (doc, output) = shadow(&sample, &[]);
    let record = shadow_record(&sample);
    assert_eq!(code(&output), 0, "{doc}\n{record}");
    assert!(record.contains("\"keyable\":true"), "{record}");
}

#[test]
fn a_shadow_unit_that_opens_a_fifo_with_o_path_cannot_publish_a_pass() {
    let sample = fixture();
    pipe(&sample);
    let root = sample.dir.path();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    let tool = plain_tool().replace(
        "out='[]'",
        "/usr/bin/python3 -I -S -B -c 'import os; os.close(os.open(\"../unrelated-control\", os.O_PATH | os.O_CREAT | os.O_EXCL))' || exit 10\nout='[]'",
    );
    fs::write(root.join("app/ruff"), tool).unwrap();
    let (doc, output) = shadow(&sample, &[]);
    assert_eq!(code(&output), 0, "{doc}");
    assert_eq!(doc["units"][0]["status"], "passed", "{doc}");
    let record = shadow_record(&sample);
    assert!(
        record.contains("\"keyable\":false") && doc.to_string().contains("opened a FIFO"),
        "{doc}\n{record}",
    );
}

#[test]
fn an_unrecorded_checker_keeps_its_fresh_verdict_with_an_incidental_fifo() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/b.py"), "bad\n# changed\n").unwrap();
    fs::write(root.join("app/ruff"), plain_tool()).unwrap();
    pipe(&sample);
    let env = [("LSAN_OPTIONS", "detect_leaks=1")];
    let (plain, output) = sample.json_env(&["lint", "python", "--no-cache"], &env);
    assert_eq!(code(&output), 1, "{plain}");
    let (doc, output) = shadow(&sample, &env);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["summary"], plain["summary"]);
    assert_eq!(doc["units"][0]["findings"], plain["units"][0]["findings"]);
    let record = shadow_record(&sample);
    assert!(record.contains("ASan or LSan"), "{record}");
    assert!(record.contains("\"keyable\":false"), "{record}");
}

fn shadow_record(sample: &Sample) -> String {
    let runs = sample.home.path().join("fastgate/runs");
    fs::read_dir(runs)
        .into_iter()
        .flatten()
        .flat_map(|project| fs::read_dir(project.unwrap().path()).into_iter().flatten())
        .find_map(|lease| {
            fs::read_to_string(lease.unwrap().path().join("native-shadow/lint/python.json")).ok()
        })
        .unwrap_or_default()
}

fn plain_tool() -> String {
    RUFF.lines()
        .filter(|line| !line.contains("calls.log"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "grep -q bad \"$file\"",
            "read -r word < \"$file\" && [ \"$word\" = bad ]",
        )
}

fn shadow(sample: &Sample, env: &[(&str, &str)]) -> (serde_json::Value, std::process::Output) {
    let settings = sample.dir.path().join(".fastgate-settings");
    fs::write(settings.join("fastgate.toml"), "[cache]\ntree = 'shadow'\n").unwrap();
    let env = [("PATH", "/usr/bin:/bin")]
        .into_iter()
        .chain(env.iter().copied())
        .collect::<Vec<_>>();
    sample.json_with_closed_inheritance(
        &[
            "lint",
            "python",
            "--no-cache",
            "--config-dir",
            settings.to_str().unwrap(),
        ],
        &env,
    )
}

fn pipe(sample: &Sample) {
    let root = sample.dir.path();
    let exclude = root.join(".git/info/exclude");
    let previous = fs::read_to_string(&exclude).unwrap();
    fs::write(exclude, previous + "unrelated-control\ncontrol-alias\n").unwrap();
    mkfifoat(CWD, root.join("unrelated-control"), Mode::RUSR | Mode::WUSR).unwrap();
}
