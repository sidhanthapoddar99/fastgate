use super::*;
use crate::install::tests::checkout;
use fastgate_run::CaseId;

fn of(id: &str, paths: &[&str]) -> Option<(Option<String>, Option<String>)> {
    let both = "web/a.test.ts more.test.ts";
    let dir = checkout(&[
        ("web/a.test.ts", ""),
        ("web/with space.test.ts", ""),
        (both, ""),
    ]);
    let paths: Vec<_> = paths.iter().map(|path| (*path).to_owned()).collect();
    let filter = Filter::Case(CaseId(id.to_owned()));
    let chosen = Chosen::of(dir.path(), &dir.path().join("web"), &paths, Some(&filter))?;
    let name = |path: PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
    let files: Vec<_> = chosen.files.into_iter().map(name).collect();
    Some((
        (!files.is_empty()).then(|| files.join(", ")),
        chosen.pattern,
    ))
}

fn some(file: Option<&str>, pattern: Option<&str>) -> Option<(Option<String>, Option<String>)> {
    Some((file.map(str::to_owned), pattern.map(str::to_owned)))
}

#[test]
fn one_case_runs_its_own_file_alone() {
    let a = Some("a.test.ts");
    assert_eq!(of("web/a.test.ts adds", &[]), some(a, Some("^adds$")));
    assert_eq!(
        of("web/with space.test.ts it", &[]),
        some(Some("with space.test.ts"), Some("^it$"))
    );
    assert_eq!(of("web/a.test.ts", &[]), some(a, None));
    assert_eq!(
        of("web/a.test.ts |unit| deep > adds", &[]),
        some(a, Some("deep(?: >)? adds$"))
    );
    assert_eq!(of("web/lost.test.ts adds", &[]), None);
    // Both files can hold the case, and its whole ID decides.
    assert_eq!(
        of("web/a.test.ts more.test.ts adds", &[]),
        some(
            Some("a.test.ts, a.test.ts more.test.ts"),
            Some("(?:^more\\.test\\.ts adds$)|(?:^adds$)")
        )
    );
}

#[test]
fn a_file_the_target_may_not_hold_does_not_stand_for_the_targets_paths() {
    let within = some(Some("a.test.ts"), Some("^adds$"));
    assert_eq!(of("web/a.test.ts adds", &["b", "."]), within);
    assert_eq!(of("web/a.test.ts adds", &["a.test.ts"]), within);
    assert_eq!(of("web/a.test.ts adds", &["b"]), some(None, Some("^adds$")));
}

#[test]
fn a_text_becomes_a_pattern_that_takes_at_least_its_cases() {
    for (text, want) in [
        ("adds", Some("adds")),
        ("a > b", Some("a(?: >)? b")),
        ("> b", Some(">? b")),
        ("a>b", Some("a>?b")),
        ("f(x) [1] $2.5 *", Some("f\\(x\\) \\[1\\] \\$2\\.5 \\*")),
        ("adds#2", Some("adds(?:#2)?")),
        ("issue #12", Some("issue (?:#12)?")),
        ("", None),
        ("unit| adds", None),
    ] {
        assert_eq!(pattern(text).as_deref(), want, "{text}");
    }
}

#[test]
fn several_texts_become_one_pattern_that_takes_the_cases_of_each() {
    let texts = |ts: &[&str]| ts.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
    assert_eq!(any_of(&texts(&["adds"])).as_deref(), Some("adds"));
    assert_eq!(
        any_of(&texts(&["adds", "a > b"])).as_deref(),
        Some("(?:adds)|(?:a(?: >)? b)")
    );
    // A text with no pattern runs every case, and the report keeps the ones the filter takes.
    assert_eq!(any_of(&texts(&["adds", "unit| adds"])), None);
}
