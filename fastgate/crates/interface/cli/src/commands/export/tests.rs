//! An export of a made-up home with two projects: one zip with each part, and none of the
//! secrets, names and paths planted in them, in any member's name or text or in the manifest.

use super::{Place, Source, Step, export, files};
use fastgate_workspace::config::test_project;
use std::io::Read;
use std::path::Path;

/// Planted where a person's files would hold them; none may reach the zip, in any case.
const PLANTED: [&str; 7] = [
    "planted-config-secret",
    "planted-url-pass",
    "planted-env-file",
    "planted-handoff",
    "acme-shop",
    "orchid",
    "test_only_",
];

/// The short ID of the one kept command.
const SHORT_ID: &str = "4f2a9c01d7be";

/// Writes `text` to `file`, making its folder.
pub(super) fn put(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
    std::fs::write(file, text).expect("file");
}

/// A home that kept two projects' runs, `acme-shop` and `OrchidShop`, whose IDs a store folder
/// spells in lowercase, and `acme-shop` itself with a secret in its config. The logs, the store
/// and the settings hold credentials no rule knows by value.
pub(super) fn made_up(dir: &Path) -> Source {
    let (home, project) = (dir.join("home"), dir.join("acme-shop"));
    let store = fastgate_store::Home::fixture(&home);
    keep_a_command(&store);
    put(
        &home.join("fastgate.yaml"),
        "retention:\n  listed-runs: 200\n",
    );
    put(&home.join("tui.toml"), "theme = 'onyx'\n");
    let kept = home.join("logs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f");
    put(&kept.join(".project-id"), "acme-shop-1a2b3c4d5e6f\n");
    let log = format!(
        "acme-shop api failed in {}\nreached postgres://ana:planted-url-pass@db/shop\n",
        project.display()
    );
    put(&kept.join("1797689188443-1/api.log"), &log);
    // What one fastgate process hands another, as a run that was killed leaves it.
    put(&kept.join("1-1/.before-handoff.bin"), "planted-handoff");
    put(&kept.join("1-2/.before-handoff.bin"), "planted-handoff");
    put(
        &kept.join("1-2/.rust-build-turn/table.json"),
        "planted-handoff",
    );
    put(&home.join("queue/v5/launch/1-1+x.plan"), "planted-handoff");
    put(&home.join("queue/v5/launch/1-1+x.ack"), "started\n");
    put(&kept.join(".env"), "API_TOKEN=planted-env-file\n");
    put(&kept.join(".env.d/keys.txt"), "TEST_ONLY_ENV_FOLDER\n");
    let orchid = home.join("logs/orchidshop-aaaaaaaaaaaa-0e0e0e0e0e0e");
    put(&orchid.join(".project-id"), "OrchidShop-aaaaaaaaaaaa\n");
    put(
        &orchid.join("1-1/unit.log"),
        "OrchidShop unit tests\nAuthorization: Bearer TEST_ONLY_ALPHA\n\
         ran deploy --token TEST_ONLY_BETA\n\
         got https://example.invalid/r?access_token=TEST_ONLY_GAMMA\n\
         {\"message\":\"failed\\nOrchidShop\",\"args\":\"[\\\"/srv/example/out\\\"]\"}\n",
    );
    put(
        &home.join("runs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f/insights/a.json"),
        "{\"note\":\"ran in /srv/example/out\"}\n",
    );
    // A secret under a label no rule knows by value, in JSON, JSON lines and JSON in a string.
    put(
        &home.join("runs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f/insights/b.json"),
        r#"{"client_secret":"TEST_ONLY_JSON_LABEL","case":{"output":"{\"password\":\"TEST_ONLY_NESTED_LABEL\"}"},"tokens":["TEST_ONLY_LISTED_A","TEST_ONLY_LISTED_B"]}"#,
    );
    // Request headers under a secret key: one the argument rule knows by its scheme, one only the
    // enclosing key marks, and the second alone, so both ways through a list agree.
    put(
        &home.join("runs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f/insights/d.json"),
        r#"{"credentials":{"headers":["Authorization: Bearer TEST_ONLY_ALPHA","Cookie: sid=TEST_ONLY_BETA"]},"alone":{"credentials":{"headers":["Cookie: sid=TEST_ONLY_GAMMA"]}},"name":"kept-public","count":4}"#,
    );
    // A test's output as JUnit keeps it: pretty JSON after a line break, a space before each
    // colon. And secrets wrapped in objects under a name that marks them, beside a plain count.
    put(
        &home.join("runs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f/insights/c.json"),
        r#"{"report":{"output":"\n{\n  \"client_secret\" : \"TEST_ONLY_FORMATTED\",\n  \"name\" : \"kept-sibling\"\n}\n"},"credentials":{"value":"TEST_ONLY_WRAPPED"},"api_tokens":[{"value":"TEST_ONLY_IN_A_LIST"}],"token_count":3}"#,
    );
    put(
        &home.join("queue/v5/retired/1-1.jsonl"),
        "{\"api_token\":\"TEST_ONLY_JSONL_LABEL\"}\n{\"jobs\":8}\n",
    );
    // Environment folders right in the logs and the runs, where a project's folder would be.
    put(&home.join("logs/.env.d/keys.txt"), "TEST_ONLY_TOP_ENV\n");
    put(&home.join("runs/prod.env/x.log"), "TEST_ONLY_TOP_ENV_RUN\n");
    put(
        &home.join("queue/v5/retired/1-1.json"),
        "{\"project\":\"acme-shop-1a2b3c4d5e6f\",\"argv\":[\"fastgate\",\"--api-key\",\"TEST_ONLY_QUEUE\"]}\n",
    );
    put(&home.join("reports/crash.md"), "# A crash\n");
    put(&home.join("update.json"), "{}\n");
    test_project::write(
        &project,
        &[(
            "boundaries/api.yaml",
            "paths: ['**']\n\
             env: { API_TOKEN: planted-config-secret, OTHER_TOKEN: '4f2a9c01d7be' }\n\
             custom:\n  tests: { type: test, run: [deploy, --token, TEST_ONLY_COMMAND], reads: [] }\n",
        )],
    );
    put(&project.join(".env"), "API_TOKEN=planted-env-file\n");
    Source {
        home,
        cwd: Some(project),
    }
}

/// One command `OrchidShop` ran, with a token among its words and a path after it, kept in the
/// store's write-ahead log as a brief writer leaves it.
fn keep_a_command(home: &fastgate_store::Home) {
    use fastgate_analytics::commands::{Command, Ended, record_ended};
    let mut store =
        fastgate_analytics::store::Store::open_brief(home, std::time::Duration::from_secs(5))
            .expect("store");
    let command = Command {
        id: "1-1".into(),
        // The same text as a secret, which a hash can be by chance.
        short_id: Some(SHORT_ID.into()),
        project: "OrchidShop-aaaaaaaaaaaa".into(),
        started_ms: 1_797_076_800_000,
        command: "run".into(),
        args: Some(
            ["run", "--token", "TEST_ONLY_ARG", "/srv/example/out"]
                .map(String::from)
                .into(),
        ),
        started_by: fastgate_base::starter::Starter::Unknown,
        worktree: "/srv/OrchidShop/w".into(),
        commit: None,
        filter: None,
        fastgate: "0".into(),
        report: Some("/srv/OrchidShop/.fastgate/logs/1-1/report.json".into()),
        exit: 0,
        whole: std::time::Duration::from_secs(4),
        parts: Err("the stages were left out".into()),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        saved_ms: None,
        uncommitted: None,
        grant_bytes: None,
        grant_threads: None,
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    };
    let ended = Ended {
        command: Some(&command),
        ..Ended::default()
    };
    record_ended(&mut store, ended).expect("kept");
    let suggested =
        "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status,
           first_run, first_fastgate, last_run, last_fastgate, ignored)
         VALUES ('OrchidShop-aaaaaaaaaaaa', 'FG6910:test:api.tests:orders --token TEST_ONLY_ARG',
           1797076803000, 1797076803000, 1, 0, 'ignored', '1-1', '0', '1-1', '0',
           '{\"reason\":\"known\",\"by\":\"Ada\",\"on\":\"2027-01-01\",\"cost\":null}')";
    let kept = store.batch(|tx| tx.execute(suggested, []));
    assert_eq!(kept.expect("a suggestion"), 1);
}

/// Every file of the zip by name, with its text.
pub(super) fn opened(zip: &Path) -> Vec<(String, String)> {
    let file = std::fs::File::open(zip).expect("the zip");
    let mut archive = zip::ZipArchive::new(file).expect("a zip");
    let mut files = Vec::new();
    for at in 0..archive.len() {
        let mut inner = archive.by_index(at).expect("a file");
        let mut text = String::new();
        inner.read_to_string(&mut text).expect("text");
        files.push((inner.name().expect("a name").into_owned(), text));
    }
    files
}

/// Each file under `folder` with its length, so a read that made or changed one shows.
pub(super) fn listing(folder: &Path) -> Vec<(String, u64)> {
    let mut files = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).expect("folder").flatten() {
            let meta = std::fs::symlink_metadata(entry.path()).expect("meta");
            if meta.is_dir() {
                stack.push(entry.path());
            }
            files.push((entry.path().display().to_string(), meta.len()));
        }
    }
    files.sort();
    files
}

/// No planted word in any member's name or text, in any case.
pub(super) fn holds_nothing_planted(files: &[(String, String)], also: &str) {
    for (name, text) in files {
        let (name_lower, text_lower) = (name.to_lowercase(), text.to_lowercase());
        for planted in PLANTED.iter().chain([&also]) {
            let planted = planted.to_lowercase();
            assert!(
                !name_lower.contains(&planted),
                "{planted} in the name {name}"
            );
            assert!(
                !text_lower.contains(&planted),
                "{planted} in {name}:\n{text}"
            );
        }
    }
}

fn manifest_of(files: &[(String, String)]) -> serde_json::Value {
    let text = &files
        .iter()
        .find(|(n, _)| n == "manifest.json")
        .expect("a manifest")
        .1;
    serde_json::from_str(text).expect("json")
}

fn holds_each_part(files: &[(String, String)]) {
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for part in [
        "settings/home/fastgate.yaml.txt",
        "settings/home/tui.toml.txt",
        "settings/project/.fastgate/fastgate.yaml.txt",
        "settings/project/.fastgate/boundaries/api.yaml.txt",
        "analytics/meta.jsonl",
        "analytics/command_run.jsonl",
        "fastgate/queue/v5/retired/1-1.json",
        "fastgate/queue/v5/launch/1-1+x.ack",
        "fastgate/reports/crash.md",
        "fastgate/update.json",
        "run-logs/logs/project-1/1797689188443-1/api.log",
        "run-logs/logs/project-2/1-1/unit.log",
        "run-logs/runs/project-1/insights/a.json",
        "manifest.json",
    ] {
        assert!(names.contains(&part), "{part} in {names:#?}");
    }
    assert!(names.iter().all(|n| !n.contains(".env")), "{names:#?}");
}

/// The zip's JSON is still JSON after scrubbing, line by line for a `.jsonl` file.
fn every_json_member_parses(files: &[(String, String)]) {
    for (name, text) in files {
        if name.ends_with(".jsonl") {
            for line in text.lines() {
                serde_json::from_str::<serde_json::Value>(line)
                    .unwrap_or_else(|e| panic!("{name}: {e}\n{line}"));
            }
        } else if name.ends_with(".json") {
            serde_json::from_str::<serde_json::Value>(text)
                .unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
        }
    }
}

/// The planted JSON's plain values survive beside the masked ones, and its nested output is
/// still JSON.
fn keeps_what_is_plain_beside_masked_json(files: &[(String, String)]) {
    let (_, text) = files
        .iter()
        .find(|(n, _)| n.ends_with("insights/c.json"))
        .expect("c.json");
    let doc: serde_json::Value = serde_json::from_str(text).expect("JSON");
    let output = doc["report"]["output"].as_str().expect("output");
    let inner: serde_json::Value = serde_json::from_str(output).expect("inner JSON");
    assert_eq!(
        inner["client_secret"],
        fastgate_base::secret::MASK,
        "{text}"
    );
    assert_eq!(inner["name"], "kept-sibling", "{text}");
    assert_eq!(doc["token_count"], 3, "{text}");
    let (_, text) = files
        .iter()
        .find(|(n, _)| n.ends_with("insights/d.json"))
        .expect("d.json");
    let doc: serde_json::Value = serde_json::from_str(text).expect("JSON");
    let mask = fastgate_base::secret::MASK;
    assert_eq!(
        doc["credentials"]["headers"],
        serde_json::json!([mask, mask]),
        "{text}"
    );
    assert_eq!(
        doc["alone"]["credentials"]["headers"],
        serde_json::json!([mask]),
        "{text}"
    );
    assert_eq!(doc["name"], "kept-public", "{text}");
    assert_eq!(doc["count"], 4, "{text}");
}

/// Each file for fastgate's own processes stays out, and each kind of it is listed once.
fn lists_what_fastgate_s_processes_hand_each_other(manifest: &serde_json::Value) {
    let left = manifest["left_out"].as_array().expect("a list").iter();
    let own = left.filter(|l| l["why"] == files::OWN);
    let own: Vec<_> = own.map(|l| l["path"].as_str().expect("a path")).collect();
    let kinds = [
        "fastgate/queue/**/*.plan",
        "run-logs/**/.project-id",
        "run-logs/**/.before-handoff.bin",
        "run-logs/**/.rust-build-turn",
    ];
    assert_eq!(own, kinds);
}

fn lists_the_environment_files(manifest: &serde_json::Value) {
    let left: Vec<(String, String)> = manifest["left_out"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|l| (l["path"].to_string(), l["why"].to_string()))
        .collect();
    let env = "\"an environment file, which can hold credentials\"".to_owned();
    for path in [
        "run-logs/logs/.env.d",
        "run-logs/runs/prod.env",
        "run-logs/logs/project-1/.env",
        "run-logs/logs/project-1/.env.d",
    ] {
        assert!(
            left.contains(&(format!("\"{path}\""), env.clone())),
            "{path} in {left:#?}"
        );
    }
}

/// A suggestion's key is no secret, although its column has the name of one. Why somebody ignored it
/// goes with it, and the person's name does not.
fn says_what_was_found_and_by_which_run(files: &[(String, String)]) {
    let rows = files
        .iter()
        .find(|(n, _)| n == "analytics/suggestion.jsonl");
    let (_, followed) = rows.expect("the suggestions");
    let followed: serde_json::Value = serde_json::from_str(followed).expect("one suggestion");
    let key = followed["key"].as_str().expect("its key");
    assert!(
        key.starts_with("FG6910:test:api.tests:"),
        "says what: {key}"
    );
    let ignored = followed["ignored"].as_str().expect("why it is ignored");
    assert!(
        ignored.contains("known") && !ignored.contains("Ada"),
        "{ignored}"
    );
    for (run, version) in [
        ("first_run", "first_fastgate"),
        ("last_run", "last_fastgate"),
    ] {
        assert_eq!(
            (&followed[run], &followed[version]),
            (&"1-1".into(), &"0".into())
        );
    }
}

#[test]
fn one_zip_holds_each_part_and_none_of_the_planted_secrets() {
    let dir = tempfile::tempdir().expect("temp");
    let source = made_up(dir.path());
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir(&downloads).expect("Downloads");
    let (home_before, project_before) = (
        listing(&source.home),
        listing(source.cwd.as_deref().expect("project")),
    );
    let mut steps: Vec<Step> = Vec::new();
    let exported = export(&source, &Place::given(downloads.clone()), &mut |s| {
        steps.push(s)
    })
    .expect("exported");
    assert_eq!(listing(&source.home), home_before, "the home is as it was");
    assert_eq!(
        listing(source.cwd.as_deref().expect("project")),
        project_before
    );
    let written: Vec<_> = std::fs::read_dir(&downloads)
        .expect("read")
        .flatten()
        .collect();
    assert_eq!(written.len(), 1, "one file, and no half zip beside it");
    assert_eq!(written[0].path(), exported.path);
    let name = exported
        .path
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    assert!(
        name.starts_with("fastgate-export-") && name.ends_with(".zip"),
        "{name}"
    );
    let files = opened(&exported.path);
    holds_each_part(&files);
    holds_nothing_planted(&files, &dir.path().display().to_string());
    every_json_member_parses(&files);
    let settings = |name: &str| &files.iter().find(|(n, _)| n == name).expect(name).1;
    let home = settings("settings/home/fastgate.yaml.txt");
    assert!(home.contains("retention.listed-runs = 200"), "{home}");
    let boundary = settings("settings/project/.fastgate/boundaries/api.yaml.txt");
    assert!(
        boundary.contains("custom.tests.run = (3 values, left out)"),
        "{boundary}"
    );
    assert!(settings("settings/home/tui.toml.txt").contains("theme = \"onyx\""));
    keeps_what_is_plain_beside_masked_json(&files);
    let runs = settings("analytics/command_run.jsonl");
    let run: serde_json::Value = serde_json::from_str(runs).expect("one run");
    assert_eq!(run["short_id"], SHORT_ID, "a reader finds the run by it");
    says_what_was_found_and_by_which_run(&files);
    let manifest = manifest_of(&files);
    lists_the_environment_files(&manifest);
    lists_what_fastgate_s_processes_hand_each_other(&manifest);
    assert!(
        manifest["withheld"]["stored binary values"].is_u64(),
        "{manifest}"
    );
    assert_eq!(manifest["fastgate"], crate::version::shown());
    assert_eq!(
        manifest["read_before_sending"],
        fastgate_base::secret::BEFORE_SHARING
    );
    assert_eq!(
        exported.read_before_sending,
        fastgate_base::secret::BEFORE_SHARING
    );
    let last = steps.last().expect("a step");
    assert_eq!(last.done, last.of);
}

#[test]
fn settings_that_do_not_load_show_their_keys_and_no_value() {
    let dir = tempfile::tempdir().expect("temp");
    let source = made_up(dir.path());
    let project = source.cwd.clone().expect("project");
    put(
        &project.join(".fastgate/local/boundaries/api.yaml"),
        "env: { API_TOKEN: TEST_ONLY_LOCAL }\ntyop: { x: 1 }\n\
         custom:\n  tests: { env: { API_TOKEN: TEST_ONLY_OWN } }\n",
    );
    put(
        &source.home.join("languages/rust.yaml"),
        "share-builds: false\n",
    );
    put(&source.home.join("tui.toml"), "TEST_ONLY_BROKEN = = \n");
    let exported = export(
        &source,
        &Place::given(dir.path().to_path_buf()),
        &mut |_| {},
    )
    .expect("exported");
    let files = opened(&exported.path);
    holds_nothing_planted(&files, &dir.path().display().to_string());
    let local = &files
        .iter()
        .find(|(n, _)| n == "settings/project/.fastgate/local/boundaries/api.yaml.txt")
        .expect("the local file")
        .1;
    assert!(local.contains("tyop.x = 1"), "{local}");
    assert!(
        local.contains("custom.tests.env.API_TOKEN = (text, left out)"),
        "{local}"
    );
    let manifest = manifest_of(&files);
    for file in ["fastgate.yaml", "languages/rust.yaml"] {
        let name = format!("settings/home/{file}.txt");
        assert!(files.iter().any(|(n, _)| *n == name), "{name}: {manifest}");
    }
    let left = manifest["left_out"].to_string();
    assert!(left.contains("settings/home/tui.toml"), "{manifest}");
}

#[test]
fn a_second_export_in_the_same_second_takes_a_number_and_leaves_the_first() {
    let dir = tempfile::tempdir().expect("temp");
    let source = made_up(dir.path());
    let place = Place::given(dir.path().to_path_buf());
    let first = export(&source, &place, &mut |_| {}).expect("first");
    let second = export(&source, &place, &mut |_| {}).expect("second");
    assert_ne!(first.path, second.path);
    assert!(first.path.is_file() && second.path.is_file());
}

#[test]
fn a_project_settings_file_under_an_environment_folder_is_left_out_by_its_own_path() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let inside = project.path().join("conf.env/extra.yaml");
    let outside = elsewhere.path().join("prod.env/shared.yaml");
    let plain = project.path().join(".fastgate/fastgate.yaml");
    let held = files::Held::open(home.path()).expect("held");
    let found = files::gather(
        &held,
        &files::Projects::default(),
        &[plain, inside, outside],
        Some(project.path()),
    );
    let names: Vec<_> = found.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["project/.fastgate/fastgate.yaml"]);
    let left: Vec<_> = found
        .left_out
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        left,
        [
            "settings/project/conf.env/extra.yaml",
            "settings/other/shared.yaml"
        ]
    );
}

#[test]
fn a_go_link_folder_does_not_get_a_project_number() {
    let dir = tempfile::tempdir().unwrap();
    let home = fastgate_store::Home::fixture(dir.path().join("home"));
    let project = fastgate_store::ProjectId::explicit("module").unwrap();
    home.go_temp(&project).unwrap();
    let held = files::Held::open(home.root()).unwrap();
    let mut projects = files::Projects::read(&held);
    assert_eq!(projects.plain("module"), "project-1");
    assert_eq!(projects.plain("another"), "project-2");
}
