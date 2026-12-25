//! `fastgate export` as a person runs it: one zip in the folder given, named in a document that
//! passes its schema, with nothing else left beside it.

use crate::common::{Sample, code, conforms, stderr, write};
use std::io::Read;

fn files_of(zip: &std::path::Path) -> Vec<(String, String)> {
    let file = std::fs::File::open(zip).expect("the zip");
    let mut zip = zip::ZipArchive::new(file).expect("a zip");
    let mut files = Vec::new();
    for at in 0..zip.len() {
        let mut part = zip.by_index(at).expect("a file");
        let mut text = Vec::new();
        part.read_to_end(&mut text).expect("its text");
        files.push((
            part.name().expect("a name").into_owned(),
            String::from_utf8_lossy(&text).into_owned(),
        ));
    }
    files
}

#[test]
fn the_config_files_of_the_project_are_in_it_and_hold_no_secret() {
    let s = Sample::of_the_examples();
    let root = s.dir.path();
    let web = "paths: [web/**]\nenv: { TOKEN: planted-secret }\nlimit: 5m\ntest: {}\n";
    write(root, ".fastgate/boundaries/web.yaml", web);
    write(root, "web/package.json", "{}");
    let to = tempfile::tempdir().expect("a folder");
    let folder = to.path().display().to_string();
    let (doc, out) = s.json(&["export", "--to", &folder]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let files = files_of(std::path::Path::new(doc["path"].as_str().expect("a path")));
    let text = |name: &str| {
        let found = files.iter().find(|(file, _)| file.contains(name));
        &found.unwrap_or_else(|| panic!("{name} in {files:?}")).1
    };
    assert!(
        text(".fastgate/fastgate.yaml").contains("case-limit"),
        "{files:?}"
    );
    text("boundaries/api.yaml");
    assert!(text("boundaries/web.yaml").contains("limit"), "{files:?}");
    let all = files
        .iter()
        .any(|(_, text)| text.contains("planted-secret"));
    assert!(!all, "a value of `env` stays out: {files:?}");
}

#[test]
fn the_command_writes_one_zip_and_its_document_names_it() {
    let s = Sample::new();
    let to = tempfile::tempdir().expect("a folder");
    let folder = to.path().display().to_string();
    let (doc, out) = s.json(&["export", "--to", &folder]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    conforms(&s, &["export"], &doc);
    let written: Vec<_> = std::fs::read_dir(to.path())
        .expect("read")
        .flatten()
        .collect();
    assert_eq!(written.len(), 1, "one zip and no half zip beside it");
    assert_eq!(doc["path"], written[0].path().display().to_string());
    assert_eq!(doc["note"], serde_json::Value::Null);
    // An agent that hands the zip on reads what to tell the person first.
    let warning = doc["read_before_sending"].as_str().unwrap_or_default();
    assert!(
        warning.starts_with("Review this zip before you share it."),
        "{doc}"
    );
    let text = s.run(&["export", "--to", &folder]);
    let said = String::from_utf8_lossy(&text.stdout);
    assert!(said.contains(warning), "{said}");
    let file = std::fs::File::open(written[0].path()).expect("the zip");
    let mut zip = zip::ZipArchive::new(file).expect("a zip");
    let mut manifest = String::new();
    zip.by_name("manifest.json")
        .expect("a manifest")
        .read_to_string(&mut manifest)
        .expect("text");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("json");
    let parts: Vec<&str> = manifest["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .filter_map(|p| p["folder"].as_str())
        .collect();
    assert_eq!(parts, ["settings", "analytics", "fastgate", "run-logs"]);
}
