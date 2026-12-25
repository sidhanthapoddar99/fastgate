//! The example of the skill's page on resources loads and checks clean.
use super::*;
use std::fs;

/// The blocks of the page whose first line names their file.
fn examples() -> Vec<(String, String)> {
    let pages = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/references");
    let mut pages = fs::read_dir(pages).unwrap().map(|page| page.unwrap());
    let page = pages.find(|page| {
        page.file_name()
            .to_string_lossy()
            .ends_with("_resources.md")
    });
    let page = fs::read_to_string(page.expect("the page on resources").path()).unwrap();
    let blocks = page.split("```").skip(1).step_by(2);
    blocks
        .filter_map(|block| {
            let (_, text) = block.split_once('\n')?;
            let first = text.lines().next()?.strip_prefix("# .fastgate/")?;
            let name = first.split([',', ' ']).next()?;
            Some((format!(".fastgate/{name}"), text.to_owned()))
        })
        .collect()
}

#[test]
fn the_example_on_the_page_loads_and_checks_clean() {
    let examples = examples();
    let names: Vec<_> = examples.iter().map(|(path, _)| path.as_str()).collect();
    let page = [
        ".fastgate/resources/search.yaml",
        ".fastgate/boundaries/api.yaml",
    ];
    assert_eq!(names, page);
    let p = Project::new(&[(".fastgate/fastgate.yaml", "")]);
    let root = p.dir.path();
    let code = [
        ("tools/search/start.sh", "exit 0\n"),
        ("tools/search/ready.sh", "exit 0\n"),
        ("tools/search/stop.sh", "exit 0\n"),
        ("services/api/pyproject.toml", "[tool.pytest]\n"),
        ("services/api/test_a.py", "def test_a(): pass\n"),
    ];
    let examples = examples.iter().map(|(path, text)| (&**path, &**text));
    for (path, text) in examples.chain(code) {
        common::write(root, path, text);
    }
    common::commit(root, "the example");
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(out.status.success(), "{doc:#}");
    clean(&doc);

    // `[]` says that its three scripts open nothing else. Without `reads` nobody has said it.
    let file = root.join(page[0]);
    let text = fs::read_to_string(&file).unwrap();
    for (reads, warnings) in [("reads: []", 0), ("", 3)] {
        let lines = text.lines().map(|line| {
            let indent = line.len() - line.trim_start().len();
            match line.trim_start().starts_with("reads:") {
                true => format!("{}{reads}", &line[..indent]),
                false => line.to_owned(),
            }
        });
        let changed = lines.collect::<Vec<_>>().join("\n");
        assert_ne!(changed, text);
        fs::write(&file, changed).unwrap();
        let (doc, _) = p.json(&["check", "--json"], &[]);
        let all = doc["diagnostics"].as_array().unwrap().iter();
        let told = all.filter(|one| one["code"] == "FG2062").count();
        assert_eq!(told, warnings, "`{reads}`: {doc:#}");
    }
}

/// FG2061 is a resource no target uses, FG2062 a file its commands name but `inputs` leaves out.
#[track_caller]
fn clean(doc: &Value) {
    for diagnostic in doc["diagnostics"].as_array().unwrap() {
        let code = diagnostic["code"].as_str().unwrap();
        assert!(!["FG2061", "FG2062"].contains(&code), "{diagnostic}");
    }
}
