//! What `tsc` reads outside its own sources and changes while it runs: packages, declarations and
//! the configs that a project extends.

use super::{Sample, TSC, WEB, code, fixture, fs};

/// A tool touches an input after discovery. The marker proves that the checker
/// reached the mutation before the supervisor rejected its result.
fn tsc_input_change(sample: &Sample, inventory_tail: &str, action: &str, marker: &str) {
    let root = sample.dir.path();
    let inventory = r#""$PWD/a.ts" "$PWD/b.ts""#;
    let tool = TSC
        .replace(inventory, &format!("{inventory}{inventory_tail}"))
        .replace(
            "if grep -q drift",
            &format!("{action}\ntouch ../.git/{marker}\nif grep -q drift"),
        );
    fs::write(root.join("web/tsc"), tool).unwrap();
    fs::write(root.join("web/a.ts"), "// changed\n").unwrap();
    let (doc, out) = sample.json(&["typecheck", WEB]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(
        root.join(".git").join(marker).exists(),
        "{marker} was not reached"
    );
}

#[test]
fn tsc_resolution_detects_a_temporary_nearer_package() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("web/tsconfig.json"), r#"{"extends":"settings"}"#).unwrap();
    fs::create_dir_all(root.join("node_modules/settings")).unwrap();
    fs::write(root.join("node_modules/settings/tsconfig.json"), "{}").unwrap();
    fs::create_dir_all(root.join("web/node_modules/settings")).unwrap();
    tsc_input_change(
        &sample,
        "",
        "echo '{}' > node_modules/settings/tsconfig.json\nrm node_modules/settings/tsconfig.json",
        "package.used",
    );
}

#[test]
fn a_temporarily_present_preferred_config_invalidates_the_typecheck() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("web/tsconfig.json"),
        r#"{"extends":"./tsconfig.base"}"#,
    )
    .unwrap();
    tsc_input_change(
        &sample,
        "",
        r#"printf '{}\n' > tsconfig.base
grep -q '{}' tsconfig.base || exit 9
rm tsconfig.base"#,
        "preferred.used",
    );
    assert!(!root.join("web/tsconfig.base").exists());
}

#[test]
fn a_restored_external_declaration_directory_invalidates_the_typecheck() {
    let sample = fixture();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for (dir, ty) in [("types", "number"), ("alternate", "string")] {
        fs::create_dir(home.join(dir)).unwrap();
        fs::write(
            home.join(dir).join("index.d.ts"),
            format!("export declare const value: {ty};\n"),
        )
        .unwrap();
    }
    let file = home.join("types/index.d.ts");
    tsc_input_change(
        &sample,
        &format!(" '{}'", file.display()),
        &format!(
            r#"mv '{home}/types' '{home}/saved'
mv '{home}/alternate' '{home}/types'
grep -q string '{file}' || exit 9
mv '{home}/types' '{home}/alternate'
mv '{home}/saved' '{home}/types'"#,
            home = home.display(),
            file = file.display(),
        ),
        "external.used",
    );
    assert!(fs::read_to_string(file).unwrap().contains("number"));
}

#[test]
fn a_dependency_manifest_change_invalidates_an_unchanged_inventory() {
    let sample = fixture();
    let root = sample.dir.path();
    let package = root.join("web/node_modules/dep");
    fs::create_dir_all(&package).unwrap();
    for file in ["a.d.ts", "b.d.ts"] {
        fs::write(package.join(file), "export declare const value: string;").unwrap();
    }
    fs::write(package.join("package.json"), r#"{"types":"a.d.ts"}"#).unwrap();
    fs::write(
        root.join(".git/info/exclude"),
        ".fastgate-settings/\nnode_modules/\n",
    )
    .unwrap();
    tsc_input_change(
        &sample,
        r#" "$PWD/node_modules/dep/a.d.ts" "$PWD/node_modules/dep/b.d.ts""#,
        r#"printf '{"types":"b.d.ts"}' > node_modules/dep/package.json"#,
        "mapping.changed",
    );
}

#[test]
fn an_external_package_manifest_above_its_declarations_is_checked() {
    let sample = fixture();
    let outside = tempfile::tempdir().unwrap();
    let package = outside.path().join("custom-types");
    let declarations = package.join("lib");
    fs::create_dir_all(&declarations).unwrap();
    for file in ["a.d.ts", "b.d.ts"] {
        fs::write(
            declarations.join(file),
            "export declare const value: string;",
        )
        .unwrap();
    }
    fs::write(declarations.join("package.json"), r#"{"name":"inner"}"#).unwrap();
    let manifest = package.join("package.json");
    fs::write(&manifest, r#"{"types":"lib/a.d.ts"}"#).unwrap();
    tsc_input_change(
        &sample,
        &format!(
            " '{lib}/a.d.ts' '{lib}/b.d.ts'",
            lib = declarations.display()
        ),
        &format!(
            r#"printf '{{"types":"lib/b.d.ts"}}' > '{}'"#,
            manifest.display()
        ),
        "mapping.changed",
    );
}

#[test]
fn a_replaced_external_config_ancestor_cannot_supply_a_preferred_extends_file() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path();
    for dir in ["active/config", "alternate/config"] {
        fs::create_dir_all(home.join(dir)).unwrap();
        fs::write(home.join(dir).join("base.json"), "{}").unwrap();
    }
    fs::write(
        home.join("alternate/config/base"),
        r#"{"compilerOptions":{"strict":false}}"#,
    )
    .unwrap();
    fs::write(
        root.join("web/tsconfig.json"),
        serde_json::json!({"extends":home.join("active/config/base")}).to_string(),
    )
    .unwrap();
    tsc_input_change(
        &sample,
        "",
        &format!(
            r#"mv '{home}/active' '{home}/retired'
mv '{home}/alternate' '{home}/active'
grep -q strict '{home}/active/config/base' || exit 9"#,
            home = home.display()
        ),
        "preferred.used",
    );
}
