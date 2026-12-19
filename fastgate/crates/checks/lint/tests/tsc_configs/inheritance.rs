//! Watch the resolution inputs as well as the selected TypeScript configs.

use super::*;

#[test]
fn tsc_resolution_accepts_a_relative_diagnostic_for_a_watched_sibling() {
    let (p, unit) = project();
    p.set("tsconfig.checked.json", r#"{"extends":"../shared.json"}"#);
    p.set("state", "parent-record");
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{result:?}");
    assert_eq!(result.findings()[0].file.as_deref(), Some("shared.json"));
    for path in [
        "../../outside.json",
        "../unselected.json",
        "hop/../../shared.json",
    ] {
        p.set("fake.sh", &SCRIPT.replace("../shared.json", path));
        assert_eq!(p.run(&unit).status(), Status::NotRun, "{path}");
    }
}

fn installed_config(specifier: &str, manifest: &str) -> (Project, Unit) {
    let (p, unit) = project();
    let folder = p.root().join("node_modules/@org/config");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("package.json"), manifest).unwrap();
    std::fs::write(folder.join("base.json"), "{}").unwrap();
    std::fs::write(folder.join("tsconfig.json"), "{}").unwrap();
    p.set(
        "tsconfig.checked.json",
        &format!(r#"{{"extends":"{specifier}"}}"#),
    );
    p.set("fake.sh", crate::common::fake(Tool::Tsc));
    (p, unit)
}

#[test]
fn tsc_resolution_tracks_scoped_packages_and_explicit_subpaths() {
    for (specifier, manifest) in [
        ("@org/config", "{}"),
        ("@org/config", r#"{"tsconfig":"./base.json"}"#),
        ("@org/config/base", "{}"),
        ("@org/config/base.json", "{}"),
        ("@org/config/base.js", "{}"),
        ("@org/config/base.d.ts", "{}"),
    ] {
        let (p, unit) = installed_config(specifier, manifest);
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::Passed, "{specifier}: {result:?}");
    }
}

#[test]
fn tsc_resolution_checks_the_manifest_base_and_nearer_candidates_again() {
    for change in [
        "echo '{}' > ../node_modules/@org/config/package.json",
        "echo '{ }' > ../node_modules/@org/config/base.json",
        "mkdir -p node_modules/@org/config; echo '{}' > node_modules/@org/config/tsconfig.json",
    ] {
        let (p, unit) = installed_config("@org/config", r#"{"tsconfig":"./base.json"}"#);
        let script = crate::common::fake(Tool::Tsc).replace(
            "exit 0 ;; esac",
            &format!("exit 0 ;; esac\ncase \"$*\" in *--listFilesOnly*) ;; *) {change} ;; esac"),
        );
        p.set("fake.sh", &script);
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::NotRun, "{change}: {result:?}");
        assert_eq!(codes(&result), ["FG9013"], "{change}: {result:?}");
    }
}

#[test]
fn tsc_resolution_uses_package_exports_for_js_membership_and_self_references() {
    use fastgate_lint::tools::js::configs::javascript_typecheck;
    let (p, unit) = installed_config(
        "@org/config/check",
        r#"{"exports":{"./check":"./base.json"}}"#,
    );
    let enabled = r#"{"compilerOptions":{"checkJs":true}}"#;
    p.set("../node_modules/@org/config/base.json", enabled);
    let checked = || javascript_typecheck(p.root(), "app/file.js", [&unit]).unwrap();
    assert!(checked());
    p.set(
        "package.json",
        r#"{"name":"@org/config","exports":{"./check":"./local.json"}}"#,
    );
    p.set("local.json", "{}");
    assert!(!checked(), "the nearest package exports its own config");
    p.set("local.json", enabled);
    assert!(checked());
}

#[test]
fn tsc_resolution_does_not_certify_an_ambiguous_redirect_or_a_link() {
    for manifest in [
        r#"{"exports":{".":{"custom":"./other.json","default":"./base.json"}}}"#,
        r#"{"typesVersions":{"*":{"*":["other.json"]}}}"#,
        r#"{"tsconfig":"./hop/../base.json"}"#,
        r#"{"tsconfig":"./missing.json"}"#,
    ] {
        let (p, unit) = installed_config("@org/config", manifest);
        assert_eq!(p.run(&unit).status(), Status::NotRun, "{manifest}");
        assert!(p.calls().is_empty());
    }
    let (p, unit) = installed_config("@org/config", "{}");
    std::os::unix::fs::symlink("../node_modules", p.root().join("app/node_modules")).unwrap();
    assert_eq!(p.run(&unit).status(), Status::NotRun);
    assert!(p.calls().is_empty());
}

#[test]
fn tsc_resolution_keeps_the_manifest_out_of_config_diagnostics() {
    let (p, unit) = installed_config("@org/config", "{}");
    p.set("state", "parent-record");
    p.set(
        "fake.sh",
        &SCRIPT.replace("../shared.json", "../node_modules/@org/config/package.json"),
    );
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun, "{result:?}");
    assert!(!p.calls().is_empty());
}

#[test]
fn tsc_resolution_watches_json_file_precedence_before_the_directory() {
    let (p, unit) = installed_config("@org/config", "{}");
    p.set(
        "../node_modules/@org/config.json",
        r#"{"extends":"./missing"}"#,
    );
    assert_eq!(p.run(&unit).status(), Status::NotRun);
    assert!(p.calls().is_empty());
    p.set("../node_modules/@org/config.json", "{}");
    assert_eq!(p.run(&unit).status(), Status::Passed);
}
