use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

struct FakeRust;

impl Language for FakeRust {
    fn runs(&self, run: &Run) -> bool {
        matches!(run.kind, RunKind::Rust(_))
    }

    fn runner<'a>(
        &'a self,
        _run: &'a Run,
        _schedule: crate::contract::Schedule<'a>,
    ) -> Option<Box<dyn crate::contract::Runner + 'a>> {
        unreachable!("not run in settings tests")
    }

    fn setting(&self, name: &str) -> Option<Setting> {
        (name == "Cargo.toml").then_some(Setting::Found)
    }
}

/// Cargo and Go name no tool, and a `custom` has none. It takes no settings, so its answer must
/// not stand for the tests beside it.
#[test]
fn checks_of_one_boundary_share_the_answer_only_when_they_are_of_one_kind() {
    let dir = tempfile::tempdir().expect("a folder");
    let api = "language: rust\nroot: .\npaths: ['api/**']\n\
               lint: false\nformat: false\ntypecheck: false\n\
               test: { unit: { packages: [api] } }\ncustom:\n  \
               one: { type: test, run: ['true'] }\n  two: { type: test, run: ['true'] }\n";
    test_project::write(dir.path(), &[("boundaries/api.yaml", api)]);
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into())));
    let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
    let runs = &loaded.config.runs;
    let of = |name: &str| alike(&loaded, runs.get_key_value(name).expect(name)).expect(name);
    assert_eq!(of("api.one"), of("api.two"));
    assert_ne!(of("api.one"), of("api.unit"));
}

#[test]
fn no_settings_skips_look_when_no_check_has_a_tool() {
    let dir = tempfile::tempdir().expect("a folder");
    let api = "language: rust\nroot: .\npaths: ['api/**']\n\
               lint: false\nformat: false\ntypecheck: false\n\
               test: { unit: { packages: [api] } }\n";
    test_project::write(dir.path(), &[("boundaries/api.yaml", api)]);
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
        .unwrap_or_else(|faults| panic!("{faults:#?}"));
    let rust = FakeRust;
    let languages = Languages::new().with(&rust);
    let kept = no_settings(
        &languages,
        &loaded,
        vec!["other/lib.rs", "Cargo.toml"],
        None,
        || panic!("look must not be built when no check has a tool"),
    );
    assert_eq!(kept, vec!["other/lib.rs"]);
}
