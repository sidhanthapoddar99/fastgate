//! An export of a made-up home and project: one zip with each part, and none of the secrets,
//! names and paths planted in them.

use super::{Place, Source, Step, export};
use std::io::Read;
use std::path::Path;

/// Planted where a person's files would hold them; none may reach the zip.
const PLANTED: [&str; 4] = [
    "planted-config-secret",
    "planted-url-pass",
    "planted-env-file",
    "acme-shop",
];

/// A home that kept one project's runs, and that project with a secret in its config.
fn made_up(dir: &Path) -> Source {
    let (home, project) = (dir.join("home"), dir.join("acme-shop"));
    let put = |file: &Path, text: &str| {
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
        std::fs::write(file, text).expect("file");
    };
    let store = fastgate_store::Home::fixture(&home);
    drop(fastgate_analytics::store::Store::open(&store).expect("store"));
    put(
        &home.join("fastgate.toml"),
        "[retention]\nlisted-runs = 200\n",
    );
    put(&home.join("tui.toml"), "theme = 'onyx'\n");
    let kept = home.join("logs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f");
    put(&kept.join(".project-id"), "acme-shop-1a2b3c4d5e6f\n");
    let log = format!(
        "acme-shop api failed in {}\nreached postgres://ana:planted-url-pass@db/shop\n",
        project.display()
    );
    put(&kept.join("1797689188443-1/api.log"), &log);
    put(&kept.join(".env"), "API_TOKEN=planted-env-file\n");
    put(
        &home.join("runs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f/insights/a.json"),
        "{}\n",
    );
    put(
        &home.join("queue/v5/retired/1-1.json"),
        "{\"project\":\"acme-shop-1a2b3c4d5e6f\"}\n",
    );
    put(&home.join("reports/crash.md"), "# A crash\n");
    put(&home.join("update.json"), "{}\n");
    std::fs::create_dir_all(&project).expect("project");
    fastgate_workspace::config::migrate::write_test_project(
        project.join("fastgate.toml"),
        "[boundary.api]\npaths = ['**']\nenv = { API_TOKEN = 'planted-config-secret' }\n\
         [target.api-tests]\nboundary = 'api'\nrunner = 'command'\ncommand = ['true']\n",
    )
    .expect("project");
    put(&project.join(".env"), "API_TOKEN=planted-env-file\n");
    Source {
        home,
        cwd: Some(project),
    }
}

/// Every file of the zip by name, with its text.
fn opened(zip: &Path) -> Vec<(String, String)> {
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

#[test]
fn one_zip_holds_each_part_and_none_of_the_planted_secrets() {
    let dir = tempfile::tempdir().expect("temp");
    let source = made_up(dir.path());
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir(&downloads).expect("Downloads");
    let mut steps: Vec<Step> = Vec::new();
    let exported = export(&source, &Place::given(downloads.clone()), &mut |s| {
        steps.push(s)
    })
    .expect("exported");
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
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for part in [
        "settings/home/fastgate.toml",
        "settings/home/tui.toml",
        "settings/project/fastgate.toml",
        "settings/project/.fastgate/boundaries/api.toml",
        "analytics/meta.jsonl",
        "fastgate/queue/v5/retired/1-1.json",
        "fastgate/reports/crash.md",
        "fastgate/update.json",
        "run-logs/logs/project-0f0f0f0f0f0f/1797689188443-1/api.log",
        "run-logs/runs/project-0f0f0f0f0f0f/insights/a.json",
        "manifest.json",
    ] {
        assert!(names.contains(&part), "{part} in {names:#?}");
    }
    assert!(names.iter().all(|n| !n.contains(".env")), "{names:#?}");
    let place = dir.path().display().to_string();
    for (name, text) in &files {
        for planted in PLANTED.iter().chain([&place.as_str()]) {
            assert!(!text.contains(planted), "{planted} in {name}:\n{text}");
        }
    }
    let manifest: serde_json::Value = serde_json::from_str(
        &files
            .iter()
            .find(|(n, _)| n == "manifest.json")
            .expect("m")
            .1,
    )
    .expect("json");
    let left = &manifest["left_out"][0];
    assert_eq!(
        left["path"], "run-logs/logs/project-0f0f0f0f0f0f/.env",
        "{manifest}"
    );
    assert_eq!(
        left["why"],
        "an environment file, which can hold credentials"
    );
    assert_eq!(manifest["fastgate"], crate::version::shown());
    let last = steps.last().expect("a step");
    assert_eq!(last.done, last.of);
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
