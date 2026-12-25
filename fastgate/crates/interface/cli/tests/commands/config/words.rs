//! `config show` and `config explain` speak in the words of the files in `.fastgate/`.

use crate::common::{Sample, code, conforms, stderr, stdout};

#[test]
fn explain_names_the_value_and_the_wider_key_that_it_comes_from() {
    let sample = Sample::of_the_examples();
    let out = sample.run(&["config", "explain", "api.unit.limit", "--limit", "7s"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.starts_with("api.unit.limit  (.fastgate/boundaries/<name>.yaml)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nvalue: \"7s\"\nsource: checks.limit, flag --limit\n"),
        "{text}"
    );

    // The name of a check and its key may come as two words.
    let (one, _) = sample.json(&["config", "explain", "api.unit.limit"]);
    let (two, out) = sample.json(&["config", "explain", "api.unit", "limit"]);
    assert_eq!(code(&out), 0, "{two}");
    assert_eq!(one["key"], two["key"]);
    assert_eq!(
        (&two["value"], &two["from_key"]),
        (&"60m".into(), &"checks.limit".into())
    );
    conforms(&sample, &["config", "explain"], &two);
}

#[test]
fn show_has_no_name_that_a_file_cannot_have() {
    let sample = Sample::of_the_examples();
    for args in [
        &["config", "show", "--case-limit", "7s"][..],
        &["config", "show", "--effective", "--case-limit", "7s"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 0, "{doc}");
        conforms(&sample, &["config", "show"], &doc);
        let rows = doc["values"].as_array().expect("values");
        let limit = rows.iter().find(|row| row["key"] == "checks.case-limit");
        let limit = limit.unwrap_or_else(|| panic!("{doc}"));
        assert_eq!(
            (&limit["value"], &limit["source"]["flag"]),
            (&"7s".into(), &"--case-limit".into())
        );
        assert_eq!(limit["overrides"][0]["value"], "45s", "{limit}");
        assert!(rows.iter().any(|row| row["key"] == "api.unit.run"), "{doc}");
        let files: Vec<_> = doc["files"].as_array().expect("files").iter().collect();
        let boundary = |row: &&&serde_json::Value| {
            let file = row["file"].as_str().unwrap_or_default();
            file.ends_with(".fastgate/boundaries/api.yaml")
        };
        assert_eq!(files.iter().filter(boundary).count(), 1, "{files:?}");
        // What each name means is one more command away, so it has to know them all.
        for row in rows {
            let key = row["key"].as_str().expect("a key");
            let out = sample.run(&["config", "explain", key]);
            assert_eq!(code(&out), 0, "{key}: {}", stderr(&out));
        }
    }
}
