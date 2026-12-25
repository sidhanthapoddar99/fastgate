use super::*;
use std::cell::Cell;
use std::fs;

thread_local! {
    /// How many folders were decided, and not answered from an earlier question.
    pub(super) static DECIDED: Cell<usize> = const { Cell::new(0) };
}

fn rules(text: &str) -> FastIgnore {
    FastIgnore::parse([(".fastignore".into(), text.into())].into()).unwrap()
}

#[test]
fn the_hint_reopens_the_excluded_parents_and_preserves_siblings() {
    let old = "/bench-data/\n!/bench-data/logs/view\n";
    let path = Path::new("bench-data/logs/view");
    let ignores = rules(old);
    assert!(ignores.skips(path, false));
    let hint = ignores.hint(path).unwrap();
    let (_, advice) = hint.split_once("If a test reads it, add ").unwrap();
    let lines = advice
        .split('`')
        .skip(1)
        .step_by(2)
        .collect::<Vec<_>>()
        .join("\n");
    let reopened = rules(&format!("{old}{lines}\n"));
    assert!(!reopened.skips(path, false), "{hint}");
    assert!(reopened.hint(path).is_none());
    for sibling in ["bench-data/tmp", "bench-data/logs/tmp"] {
        assert!(reopened.skips(sibling.as_ref(), false), "{hint}");
    }
}

#[test]
fn the_same_paths_are_ignored_as_in_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("app/logs")).unwrap();
    fs::create_dir_all(root.join("logs")).unwrap();
    fs::create_dir_all(root.join("app/deep")).unwrap();
    let files = [
        (
            ".fastignore",
            "/logs/\n!/logs/child\n*.tmp\n**/generated/**\n\\!flag\n\\#name\nspace\\ \n{a,b}\n#comment\n",
        ),
        ("app/.fastignore", "!/x.tmp\n/deep/*\n!/deep/[ab].js\n"),
        ("logs/.fastignore", "!child\n"),
    ];
    for (name, text) in files {
        fs::write(root.join(name.replace(".fastignore", ".gitignore")), text).unwrap()
    }
    let compiled =
        FastIgnore::parse(files.map(|(p, t)| (p.to_owned(), t.to_owned())).into()).unwrap();
    let git = |args: &[&str]| crate::git::run_git(root, args, &[1]).unwrap();
    git(&["init", "-q"]);
    let paths = [
        "app/x.tmp",
        "app/logs/x",
        "app/nested/x.tmp",
        "logs/child",
        "logs",
        "app/deep/a.js",
        "app/deep/c.js",
        "!flag",
        "#name",
        "generated/x",
        "generated",
        "app/generated/file",
        "app/space ",
        "app/{a,b}",
        "app/a",
    ];
    let listed = git(&[&["check-ignore", "--no-index", "--"][..], &paths].concat());
    let ignored = std::str::from_utf8(&listed.stdout)
        .unwrap()
        .lines()
        .collect::<Vec<_>>();
    for path in paths {
        assert_eq!(
            compiled.skips(path.as_ref(), root.join(path).is_dir()),
            ignored.contains(&path),
            "{path}"
        );
    }
}

#[test]
fn the_hint_uses_the_deepest_file_that_can_decide_and_quotes_git_literals() {
    let rules = |line: &str| {
        FastIgnore::parse([("lib/.fastignore".into(), format!("/out/\n{line}"))].into()).unwrap()
    };
    let path = Path::new("lib/out/a[1].log");
    let mut hint = rules("").hint(path).unwrap();
    assert!(
        hint.contains(r#"`/out/a\[1\].log` to `lib/.fastignore`"#),
        "{hint}"
    );
    let (_, advice) = hint.split_once("If a test reads it, add ").unwrap();
    let lines = advice
        .split('`')
        .skip(1)
        .step_by(2)
        .collect::<Vec<_>>()
        .join("\n");
    let fixed = rules(&lines);
    assert!(fixed.keeps(path, false));
    assert!(fixed.skips("lib/out/a1.log".as_ref(), false));
    fixed.refresh_hints(&mut hint);
    assert!(hint.is_empty());
}

#[test]
fn reopening_a_parent_also_handles_its_newly_active_rules() {
    let mut files = BTreeMap::from([
        (".fastignore".to_owned(), "/logs/\n".to_owned()),
        (
            "logs/.fastignore".to_owned(),
            "/input\n!/other\n".to_owned(),
        ),
    ]);
    let path = Path::new("logs/input");
    let mut hint = FastIgnore::parse(files.clone())
        .unwrap()
        .hint(path)
        .unwrap();
    let (_, advice) = hint.split_once("If a test reads it, add ").unwrap();
    let (steps, _) = advice.split_once(" to keep it counted").unwrap();
    for step in steps.split(", then add ") {
        let (lines, file) = step
            .split_once("` to `")
            .map_or((step, ".fastignore"), |(lines, file)| {
                (lines, file.trim_end_matches('`'))
            });
        let text = files.get_mut(file).expect("a named rule file");
        for line in lines.split("`, then `") {
            text.push_str(line.trim_matches('`'));
            text.push('\n');
        }
    }
    let fixed = FastIgnore::parse(files).unwrap();
    assert!(fixed.keeps(path, false), "{hint}");
    assert!(fixed.skips("logs/other".as_ref(), false), "{hint}");
    fixed.refresh_hints(&mut hint);
    assert!(hint.is_empty());
}

#[test]
fn only_proven_blanket_exclusions_can_drop_a_parent_revision() {
    let dir = Path::new("work");
    let marker = |p: &Path| p == Path::new("work/.keep");
    for text in [
        "/work/",
        "work/*",
        "/work/**",
        "work\n!/work/\n/work/*\n!/work/.keep",
    ] {
        assert!(rules(text).excludes_new_children(dir, marker), "{text}");
    }
    for text in [
        "/work/*.tmp",
        "/work/*\n!/work/missing",
        "/work/*\n!/work/*.in",
        "/work/*\n!input",
        "/work/*\n!**/input",
        "/work/*\n!/work/next/",
        "/work/*\n!/work/.keep",
    ] {
        assert!(!rules(text).excludes_new_children(dir, |_| false), "{text}");
    }
    let nested = FastIgnore::parse(
        [
            (".fastignore".into(), "/work/*".into()),
            ("work/.fastignore".into(), "!input".into()),
        ]
        .into(),
    )
    .unwrap();
    assert!(!nested.excludes_new_children(dir, marker));
    let own = rules("/work/*\n!/work/.keep").prefixed(Path::new("app"));
    assert!(own.excludes_new_children(Path::new("app/work"), |p| p == Path::new("app/work/.keep")));
    assert!(!own.excludes_new_children(dir, marker));
}

/// A path is decided at each of its folders. A checkout asks for each of its files, so a folder that
/// was decided for one file is not decided again for the next one.
#[test]
fn a_folder_is_decided_once_for_all_that_lies_in_it() {
    for text in ["/logs/*\n!/logs/keep\n", "/logs/*\n"] {
        let ignores = rules(text);
        let names: Vec<String> = (0..20).map(|at| format!("d{at}")).collect();
        let deep = PathBuf::from(names.join("/"));
        DECIDED.set(0);
        for file in 0..50 {
            assert!(!ignores.skips(&deep.join(format!("{file}.rs")), false));
        }
        assert_eq!(DECIDED.get(), names.len() + 1);
        assert!(ignores.skips(Path::new("logs/a/b/c.txt"), false));
        assert_eq!(
            ignores.keeps(Path::new("logs/keep"), false),
            text.contains('!')
        );
        assert!(!ignores.skips(Path::new("app/logs/x"), false));
    }
}

/// Every file of a checkout is asked for, so what no line can answer costs nothing.
#[test]
fn exceptions_alone_leave_nothing_out_and_decide_no_folder_for_it() {
    let kept = rules("# Docs that the tests read\n!/docs/**\n");
    DECIDED.set(0);
    assert!(!kept.skips(Path::new("src/a/b.rs"), false));
    assert_eq!(DECIDED.get(), 0);
    assert!(kept.keeps(Path::new("docs/a.md"), false));
    assert!(rules("!/docs/**\n/docs/old/\n").skips(Path::new("docs/old/a.md"), false));
}

/// Each `!` line that keeps one of Git's ignored paths, with its file, line and literal base.
fn reopened(files: &[(&str, &str)], ignored: &[&str]) -> Vec<(String, u32, PathBuf)> {
    let files = files.iter().map(|(f, t)| (f.to_string(), t.to_string()));
    let rules = FastIgnore::parse(files.collect()).unwrap();
    let ignored: Vec<String> = ignored.iter().map(|p| p.to_string()).collect();
    let lines = rules.reopens(&ignored);
    let found = lines
        .iter()
        .map(|l| (l.file.to_owned(), l.line, l.base.to_owned()));
    found.collect()
}

#[test]
fn a_line_that_keeps_only_tracked_files_reopens_nothing() {
    let rules = [(".fastignore", "!/logs/\n/logs/*\n!/logs/.gitignore\n")];
    assert_eq!(reopened(&rules, &["logs/run.log", "target/"]), []);
    assert_eq!(reopened(&rules, &[]), []);
}

#[test]
fn a_line_that_keeps_an_ignored_path_reopens_it_below_its_literal_base() {
    let root = [(".fastignore", "# kept\n!/app/node_modules/\n!*.gen\n")];
    let files = ["app/node_modules/pkg/index.js", "lib/x.log"];
    let kept = reopened(&root, &files);
    assert_eq!(kept, [(".fastignore".into(), 2, "app/node_modules".into())]);
    // A line with a leading wildcard can keep a path anywhere below its file's folder.
    let kept = reopened(&root, &["x/a.gen"]);
    assert_eq!(kept, [(".fastignore".into(), 3, PathBuf::new())]);
    // A folder Git lists whole may hold a file the wildcard keeps.
    let kept = reopened(&root, &["lib/node_modules/"]);
    assert_eq!(kept, [(".fastignore".into(), 3, PathBuf::new())]);
    let nested = [("front/.fastignore", "!/dist/\n")];
    let kept = reopened(&nested, &["front/dist/", "back/dist/"]);
    assert_eq!(kept, [("front/.fastignore".into(), 1, "front/dist".into())]);
    assert_eq!(reopened(&nested, &["back/dist/"]), []);
}
