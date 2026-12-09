use super::*;

fn parse(root: &clap::Command, args: &[&str], json: bool) -> Printed {
    let words = ["fastgate"]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let error = root
        .clone()
        .try_get_matches_from(&words)
        .expect_err("clap stopped");
    let path = path::path_in_args(root, &words);
    parse_error(root, &error, &path, &words, json)
}

#[test]
fn parser_errors_keep_their_code_and_repair_hints() {
    let root = tree::tree();
    for (args, prefix, expected) in [
        (
            &["explain", "FG1001", "FG1002"][..],
            "FG1001",
            &["`FG1002` is extra", "= note: usage: fastgate explain"][..],
        ),
        (
            &["explian", "FG1001"][..],
            "FG1002",
            &["hint: run fastgate explain FG1001"][..],
        ),
        (
            &["help", "--jsn"][..],
            "FG1003",
            &["hint: run fastgate help --json"][..],
        ),
    ] {
        let printed = parse(&root, args, false);
        assert_eq!(printed.exit, 2);
        assert!(printed.stdout.is_empty());
        assert!(
            printed.stderr.starts_with(&format!("error[{prefix}]: ")),
            "{}",
            printed.stderr
        );
        assert!(
            expected.iter().all(|hint| printed.stderr.contains(*hint)),
            "{}",
            printed.stderr
        );
    }
    let printed = parse(&root, &["__crash", "nowhere", "--json"], true);
    assert_eq!(printed.exit, 2);
    let doc: serde_json::Value = serde_json::from_str(&printed.stdout).unwrap();
    assert!(
        doc["diagnostics"][0]["notes"]
            .to_string()
            .contains("main, thread, late"),
        "{doc}"
    );
}

#[test]
fn help_is_for_where_the_parser_stopped() {
    let root = tree::tree();
    for args in [["--help", "explain"], ["-hV", "explain"]] {
        let printed = parse(&root, &args, true);
        assert_eq!(printed.exit, 0);
        let doc: serde_json::Value = serde_json::from_str(&printed.stdout).unwrap();
        assert!(doc.get("catalog").is_some(), "{doc:#}");
        assert!(doc.get("entry").is_none(), "{doc:#}");
    }
    let printed = parse(&root, &["--help", "explain"], false);
    assert!(printed.stdout.contains("Start here:"), "{}", printed.stdout);
    let printed = parse(&root, &["home", "--help", "status"], true);
    let doc: serde_json::Value = serde_json::from_str(&printed.stdout).unwrap();
    assert_eq!(doc["entry"]["path"], "home");
}
