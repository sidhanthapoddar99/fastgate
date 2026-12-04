//! TypeScript's checker and inventory commands can consult inputs outside the reported program.

use super::{clone, decision, fixture, git, run};
use crate::common::{
    Sample, code, fx_shadow,
    warm::{quiet_folder, settle_inputs, until_hit},
};
use fastgate_tree::Root;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

const NAMED: &[&str] = &["app-types"];
const COLD: &[&str] = &["--no-cache", "app-types"];
pub(super) const BAD_VERSION: &str = ".fixture-controls/native-version/wrong-tsc";
pub(super) const BAD_CHECK: &str = ".fixture-controls/broken-tsc";

// Shared with gate fixtures that still count their original call log. The recorded mode opens
// only the ignored fixture controls and exclusively creates a marker for each invocation.
pub(in crate::analysis) const TSC: &str = r#"
case "$PWD" in */app|*/peer) prefix=; top=${PWD%/*} ;; *) prefix=app/; top=$PWD ;; esac
case "${fixture_recorded:-}" in
    1) controls="$top/.fixture-controls"; wrong_tsc="$controls/native-version/wrong-tsc" ;;
    *) controls="$top/.git"; wrong_tsc="$controls/wrong-tsc" ;;
esac
record_call() {
    if [ "${FG_FIXTURE_NO_CALL_FILES:-}" = 1 ]; then return 0; fi
    if [ "${fixture_recorded:-}" = 1 ]; then
        mktemp "${FASTGATE_HOME%/*}/fixture-calls/${top##*/}/tsc.$1.XXXXXX" >/dev/null || exit 2
    elif [ -n "$2" ]; then
        printf '%s\n' "$1" >> "$controls/tsc.$2"
    fi
}
if [ "$1" = "--version" ]; then
    record_call version versions
    if [ -f "$wrong_tsc" ]; then echo 'Version 8.0.0'; else echo 'Version 7.0.2'; fi
    exit 0
fi
if [ "${fixture_recorded:-}" = 1 ]; then
    cat "${prefix}tsconfig.json" >/dev/null || exit 2
elif [ -f "$controls/broken-tsc" ]; then
    exit 2
fi
case "$*" in *--showConfig*)
    record_call config ""
    echo '{"compilerOptions":{}}'
    exit 0
;; esac
files() {
    printf '%s\n' "$PWD/${prefix}a.ts"
    if [ -f "${prefix}b.ts" ]; then printf '%s\n' "$PWD/${prefix}b.ts"; fi
    if [ -f "$top/shared/value.ts" ]; then printf '%s/shared/value.ts\n' "$top"; fi
    # fixture inventory
}
resolve() {
    bad_resolution=0
    # fixture resolution
}
case "$*" in *--listFilesOnly*)
    record_call inventory ""
    if [ "${fixture_recorded:-}" = 1 ] && [ -f "$controls/native-preflight/fail-once" ]; then
        rm "$controls/native-preflight/fail-once" || exit 2
        exit 2
    fi
    inventory=1
    resolve
    files
    exit 0
;; esac
if [ "${fixture_recorded:-}" = 1 ]; then
    record_call check ""
    if [ -f "$controls/broken-tsc" ]; then exit 2; fi
else
    # The lane fixture inserts its producer barrier at this log write.
    echo check >> "$top/.git/tsc.checks"
fi
inventory=0
resolve
if [ "$bad_resolution" = 1 ] || grep -qs broken "${prefix}a.ts" "${prefix}b.ts" "$top/shared/value.ts"; then
    printf '%sa.ts(1,1): error TS2322: imported value has the wrong type\n' "$prefix"
    files
    exit 1
fi
files
"#;

pub(in crate::analysis) fn recorded_tsc() -> String {
    format!("fixture_recorded=1\n{TSC}")
}

pub(in crate::analysis) fn probe_controls(sample: &Sample, root: &Path) {
    const IGNORES: &str = "/.fixture-controls/\n";
    let ignore = root.join(".gitignore");
    let content = fs::read_to_string(&ignore).unwrap();
    if !content.contains(IGNORES) {
        fs::write(ignore, format!("{content}{IGNORES}")).unwrap();
    }
    for folder in [
        ".fixture-controls/native-version",
        ".fixture-controls/native-preflight",
    ] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::create_dir_all(calls(sample, root)).unwrap();
}

fn calls(sample: &Sample, root: &Path) -> std::path::PathBuf {
    sample
        .home
        .path()
        .join("fixture-calls")
        .join(root.file_name().unwrap())
}

pub(super) fn checks(sample: &Sample, root: &Path) -> usize {
    fs::read_dir(calls(sample, root))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("tsc.check.")
        })
        .count()
}

fn with_tool(sample: &Sample, tool: &str) {
    let root = sample.dir.path();
    fs::write(root.join("app/tsc"), tool).unwrap();
    git(root, &["add", "app"]);
    git(root, &["commit", "-qm", "set up the resolver fixture"]);
    fs::write(root.join("app/a.ts"), "export const value = 2;\n").unwrap();
}

fn with_resolution(sample: &Sample, resolver: &str, inventory: &str) {
    let tool = recorded_tsc()
        .replace(
            "# fixture resolution",
            &format!("if {resolver}; then bad_resolution=1; fi"),
        )
        .replace("# fixture inventory", inventory);
    with_tool(sample, &tool);
}

fn warm(sample: &Sample, extra: &[&Path], mut check: impl FnMut(i32) -> Value) {
    // A fresh run can teach the shape, then a later run can credit the pass.
    until_hit(
        sample,
        extra,
        || check(0),
        |doc| match decision(doc, "app-types") {
            "hit" => true,
            "miss" => false,
            other => panic!("unexpected cache decision {other}: {doc}"),
        },
    );
}

fn recorded_check(sample: &Sample, exit: i32, args: &[&str], extra: &[(&str, &Path)]) -> Value {
    let path = fx_shadow::path(sample);
    let mut env = vec![
        ("PATH", path.as_str()),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("FG_FIXTURE_NO_CALL_FILES", "1"),
    ];
    env.extend(
        extra
            .iter()
            .map(|(name, path)| (*name, path.to_str().unwrap())),
    );
    let words = [&["typecheck", "--changed", "HEAD^"][..], args].concat();
    let (doc, out) = sample.json_with_closed_inheritance(&words, &env);
    assert_eq!(code(&out), exit, "{doc}");
    doc
}

fn type_error(doc: &Value) {
    assert_eq!(doc["units"][0]["status"], "failed", "{doc}");
    assert_eq!(doc["units"][0]["findings"][0]["rule"], "TS2322", "{doc}");
}

fn missed_with_type_error(doc: &Value) {
    assert_eq!(decision(doc, "app-types"), "miss", "{doc}");
    type_error(doc);
}

#[test]
fn a_consulted_package_manifest_can_change_without_changing_the_program_list() {
    package_manifest_changes(false);
}

fn package_manifest_changes(shadow: bool) {
    let (sample, manifest) = package_manifest_fixture();
    if shadow {
        fx_shadow::enable(&sample);
        recorded_check(&sample, 0, COLD, &[]);
    } else {
        fx_shadow::enable_reuse(&sample);
        warm(&sample, &[], |exit| {
            recorded_check(&sample, exit, NAMED, &[])
        });
    }
    fs::write(&manifest, r#"{"types":"../../types/string.d.ts"}"#).unwrap();
    let doc = recorded_check(&sample, 1, COLD, &[]);
    type_error(&doc);
    if shadow {
        fx_shadow::check_path(
            &sample,
            &doc,
            "typecheck",
            "app-types",
            "app/node_modules/choice/package.json",
        );
    } else {
        missed_with_type_error(&recorded_check(&sample, 1, NAMED, &[]));
    }
}

fn package_manifest_fixture() -> (Sample, PathBuf) {
    let sample = fixture("");
    let root = sample.dir.path();
    let app = root.join("app");
    let package = app.join("node_modules/choice");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(app.join("types")).unwrap();
    fs::write(app.join(".gitignore"), "b.ts\nnode_modules/\n").unwrap();
    fs::write(
        app.join("types/number.d.ts"),
        "export declare const value: number;",
    )
    .unwrap();
    fs::write(
        app.join("types/string.d.ts"),
        "export declare const value: string;",
    )
    .unwrap();
    with_resolution(
        &sample,
        r#"grep -Fq 'string.d.ts' node_modules/choice/package.json &&
            grep -Fq 'value: string' types/string.d.ts"#,
        r#"cat types/number.d.ts types/string.d.ts >/dev/null || exit 2
        printf '%s\n' "$PWD/types/number.d.ts" "$PWD/types/string.d.ts""#,
    );
    let manifest = package.join("package.json");
    fs::write(&manifest, r#"{"types":"../../types/number.d.ts"}"#).unwrap();
    (sample, manifest)
}

#[test]
fn a_new_preferred_candidate_in_an_external_namespace_refuses_reuse() {
    preferred_candidate_appears(false);
}

fn preferred_candidate_appears(shadow: bool) {
    let (sample, external) = external_candidate_fixture();
    let env = [("TS_FIXTURE_MODULE", external.path())];
    let check = |exit| recorded_check(&sample, exit, NAMED, &env);
    let base = if shadow {
        fx_shadow::enable(&sample);
        Some(recorded_check(&sample, 0, COLD, &env))
    } else {
        fx_shadow::enable_reuse(&sample);
        warm(&sample, &[external.path()], check);
        None
    };
    fs::write(
        external.path().join("lib/value.ts"),
        "export const value = 'bad';",
    )
    .unwrap();
    let doc = recorded_check(&sample, 1, COLD, &env);
    type_error(&doc);
    if let Some(base) = base {
        check_preferred_path(&sample, &base, external.path());
        check_preferred_path(&sample, &doc, external.path());
    } else {
        missed_with_type_error(&check(1));
    }
}

/// The checkout and the outside namespace are siblings, so the namespace is one level up.
fn external_candidate_fixture() -> (Sample, tempfile::TempDir) {
    let parent = quiet_folder("external-candidate");
    let sample = super::configure(Sample::in_target_folder(&parent), "");
    let external = tempfile::tempdir_in(&parent).unwrap();
    let library = external.path().join("lib");
    fs::create_dir(&library).unwrap();
    fs::write(
        library.join("value.d.ts"),
        "export declare const value: number;",
    )
    .unwrap();
    with_resolution(
        &sample,
        r#"[ -f "$TS_FIXTURE_MODULE/lib/value.ts" ] && grep -Fq bad "$TS_FIXTURE_MODULE/lib/value.ts""#,
        r#"cat "$TS_FIXTURE_MODULE/lib/value.d.ts" >/dev/null || exit 2
        printf '%s\n' "$TS_FIXTURE_MODULE/lib/value.d.ts""#,
    );
    (sample, external)
}

fn check_preferred_path(sample: &Sample, doc: &Value, external: &Path) {
    let dir = external.file_name().unwrap().to_str().unwrap();
    fx_shadow::check_label(
        sample,
        doc,
        "typecheck",
        "app-types",
        Root::up(1).unwrap(),
        &format!("{dir}/lib/value.ts"),
    );
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_tsc_consulted_package_manifest() {
    package_manifest_changes(true);
}

#[test]
#[ignore = "requires the closed recorder for forced-fresh FX acceptance"]
fn fx_shadow_tsc_external_preferred_candidate() {
    preferred_candidate_appears(true);
}

#[test]
fn a_literal_version_probe_in_a_clone_stays_bound_to_its_original_path() {
    let sample = fixture("");
    let root = sample.dir.path();
    let marker = root.join(BAD_VERSION);
    let literal = marker.to_str().unwrap().replace('\'', "'\"'\"'");
    let tool = recorded_tsc().replace(r#"[ -f "$wrong_tsc" ]"#, &format!("[ -f '{literal}' ]"));
    with_tool(&sample, &tool);
    let copy = clone(&sample);
    fs::copy(root.join("app/a.ts"), copy.path().join("app/a.ts")).unwrap();
    warm(&sample, &[copy.path()], |exit| {
        run(&sample, root, "0", exit, NAMED)
    });
    let shared = run(&sample, copy.path(), "0", 0, NAMED);
    assert_eq!(decision(&shared, "app-types"), "hit", "{shared}");
    fs::write(marker, "").unwrap();
    let doc = run(&sample, copy.path(), "0", 3, NAMED);
    assert_eq!(decision(&doc, "app-types"), "miss", "{doc}");
    assert!(doc["diagnostics"].to_string().contains("FG9003"), "{doc}");
}

#[test]
fn an_unsampled_repeat_checks_a_semantic_command_only_marker() {
    let sample = fixture("");
    fx_shadow::enable_reuse(&sample);
    let root = sample.dir.path();
    warm(&sample, &[], |exit| {
        recorded_check(&sample, exit, NAMED, &[])
    });
    fs::write(root.join(BAD_CHECK), "").unwrap();
    let cold = recorded_check(&sample, 3, COLD, &[]);
    assert_eq!(cold["units"][0]["status"], "not-run", "{cold}");
    let doc = recorded_check(&sample, 3, NAMED, &[]);
    assert_eq!(decision(&doc, "app-types"), "miss", "{doc}");
    assert_eq!(
        doc["units"][0]["status"], cold["units"][0]["status"],
        "{doc}"
    );
}

#[test]
fn refreshing_a_pass_preserves_a_dependency_read_only_by_the_semantic_check() {
    let sample = fixture("");
    fx_shadow::enable_reuse(&sample);
    let root = sample.dir.path();
    let app = root.join("app");
    let model = app.join("node_modules/model");
    fs::create_dir_all(&model).unwrap();
    fs::write(app.join(".gitignore"), "b.ts\nnode_modules/\n").unwrap();
    let dependency = model.join("index.d.ts");
    fs::write(&dependency, "export declare const value: number;").unwrap();
    with_resolution(
        &sample,
        r#"[ "$inventory" = 0 ] && grep -Fq 'value: string' node_modules/model/index.d.ts"#,
        r#"if [ "$inventory" = 1 ] && ! grep -Fq named tsconfig.json; then
            test -f node_modules/model/index.d.ts || exit 2
        fi
        printf '%s\n' "$PWD/node_modules/model/index.d.ts""#,
    );
    warm(&sample, &[], |exit| {
        recorded_check(&sample, exit, NAMED, &[])
    });
    fs::write(app.join("tsconfig.json"), r#"{"fixtureInventory":"named"}"#).unwrap();
    settle_inputs(&sample, &[]);
    let refreshed = recorded_check(&sample, 0, NAMED, &[]);
    assert_eq!(decision(&refreshed, "app-types"), "miss", "{refreshed}");
    warm(&sample, &[], |exit| {
        recorded_check(&sample, exit, NAMED, &[])
    });
    fs::write(&dependency, "export declare const value: string;").unwrap();
    type_error(&recorded_check(&sample, 1, COLD, &[]));
    missed_with_type_error(&recorded_check(&sample, 1, NAMED, &[]));
}
