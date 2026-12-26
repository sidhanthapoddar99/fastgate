//! Installed packages count by what their installer wrote down, and code that lies elsewhere means a
//! fresh run.

use super::ignored::{all, ignored, ignoring, of};
use super::*;
use crate::files::ignored::Wanted;

#[test]
fn each_package_manager_counts_by_its_marker() {
    let markers = [
        "node_modules/.package-lock.json",
        "node_modules/.pnpm/lock.yaml",
        "web/node_modules/.yarn-integrity",
        "web/node_modules/.yarn-state.yml",
        "vendor/modules.txt",
        "vendor/composer/installed.json",
    ];
    for marker in markers {
        let fixture = ignoring("node_modules\nvendor\n");
        fixture.write(marker, "one");
        fixture.write("node_modules/.modules.yaml", "one");
        let was = ignored(&fixture, &all());
        fixture.write("node_modules/.modules.yaml", "two");
        assert_eq!(ignored(&fixture, &all()).installed(), was.installed());
        fixture.write(marker, "two");
        assert_ne!(
            ignored(&fixture, &all()).installed(),
            was.installed(),
            "{marker}"
        );
        assert_eq!(ignored(&fixture, &all()).files(), was.files());
    }
}

#[test]
fn packages_without_a_marker_count_by_name_and_version() {
    let fixture = ignoring("node_modules\n");
    let install = |package: &str, version: &str| {
        let text = format!(r#"{{"name":"x","version":"{version}"}}"#);
        fixture.write(&format!("node_modules/{package}/package.json"), &text);
        ignored(&fixture, &all()).installed()
    };
    let one = install("@types/node", "1.0.0");
    assert_eq!(install("@types/node", "1.0.0"), one);
    assert_ne!(install("@types/node", "1.0.1"), one);
    assert_eq!(install("@types/node", "1.0.0"), one);
    assert_ne!(install("vite", "8.0.0"), one);
}

/// Node skips a byte-order mark, and a test's own package can hold a manifest that no tool reads.
#[test]
fn a_manifest_with_a_mark_gives_its_version_and_a_broken_one_its_bytes() {
    let fixture = ignoring("node_modules\n");
    let holds = |text: &str| {
        fixture.write("node_modules/odd/package.json", text);
        ignored(&fixture, &all()).installed()
    };
    let plain = holds(r#"{"version":"1.0.0"}"#);
    assert_eq!(holds("\u{feff}{\"version\":\"1.0.0\"}"), plain);
    assert_ne!(holds("\u{feff}{\"version\":\"1.0.1\"}"), plain);
    let seen = ["{ broken", "{ broken too", "", "{}", r#"{"version":1}"#].map(holds);
    for (at, one) in seen.iter().enumerate() {
        assert_ne!(one, &plain);
        assert!(!seen[..at].contains(one), "{at}");
    }
}

#[test]
fn code_generated_into_installed_packages_counts_by_content() {
    let fixture = ignoring("node_modules\n");
    fixture.write("node_modules/.pnpm/lock.yaml", "one");
    let generated = [
        "node_modules/.prisma/client/index.js",
        "node_modules/.zenstack/models.js",
        "node_modules/.pnpm/@prisma+client@6.1.0/node_modules/.prisma/client/index.js",
    ];
    for path in generated {
        fixture.write(path, "one");
        let was = ignored(&fixture, &all());
        fixture.write(path, "two");
        let now = ignored(&fixture, &all());
        assert_ne!(now.files(), was.files(), "{path}");
        assert_eq!(now.installed(), was.installed());
    }
    let was = ignored(&fixture, &all());
    for path in [".cache/x", ".vite/deps/x.js", ".bin/vite"] {
        fixture.write(&format!("node_modules/{path}"), "x");
    }
    assert_eq!(ignored(&fixture, &all()).files(), was.files(), "known ones");
}

/// pip uses forward slashes in file URLs, including on Windows.
fn direct_url(folder: &str, editable: bool) -> String {
    let path = fastgate_base::path::slashes(Path::new(folder)).unwrap();
    let url = format!("file:///{}", path.trim_start_matches('/'));
    let info = if editable {
        serde_json::json!({"editable": true})
    } else {
        serde_json::json!({})
    };
    serde_json::json!({"url": url, "dir_info": info}).to_string()
}

/// A virtual environment as pip or uv makes it: with the checkout's path in four places.
fn install(fixture: &Fixture, version: &str) {
    let root = fixture.root.display();
    let site = ".venv/lib/python3.13/site-packages";
    let script = sealed_text(&format!("#!{root}/.venv/bin/python"));
    let home = format!("home = /usr/bin\ncommand = /usr/bin/python3 -m venv {root}/.venv\n");
    fixture.write(".venv/.gitignore", "*");
    fixture.write(".venv/pyvenv.cfg", &home);
    fixture.write(".venv/bin/pytest", &format!("#!{root}/.venv/bin/python"));
    let record = format!(
        "../../../bin/pytest,sha256={script},200\npytest/__init__.py,sha256={version},10\n\
         pytest-9.dist-info/RECORD,,\n"
    );
    fixture.write(&format!("{site}/pytest-9.dist-info/RECORD"), &record);
    let url = direct_url(&root.to_string(), true);
    let record = format!(
        "__editable__.app.pth,sha256={script},50\napp-1.dist-info/direct_url.json,sha256={script},9\n"
    );
    fixture.write(&format!("{site}/app-1.dist-info/direct_url.json"), &url);
    fixture.write(&format!("{site}/app-1.dist-info/RECORD"), &record);
    fixture.write(
        &format!("{site}/__editable__.app.pth"),
        &format!("{root}/src"),
    );
}

fn sealed_text(text: &str) -> String {
    fastgate_base::hex::encode(Sha256::digest(text))
}

#[test]
fn a_virtual_environment_with_the_same_packages_is_the_same_in_two_checkouts() {
    let (here, there) = (ignoring(""), ignoring(""));
    install(&here, "one");
    install(&there, "one");
    let was = ignored(&here, &all());
    assert_eq!(
        was.unwatched,
        names(&[]),
        "its own ignore file hides it whole"
    );
    assert_eq!(was.installed(), ignored(&there, &all()).installed());
    assert_ne!(was.installed(), ignored(&ignoring(""), &all()).installed());
    install(&there, "two");
    assert_ne!(was.installed(), ignored(&there, &all()).installed());

    // A package that was copied here by hand has no list.
    let site = ".venv/lib/python3.13/site-packages";
    here.write(&format!("{site}/__pycache__/own.pyc"), "x");
    assert_eq!(was.installed(), ignored(&here, &all()).installed());
    here.write(&format!("{site}/own/__init__.py"), "");
    assert_ne!(was.installed(), ignored(&here, &all()).installed());
}

#[cfg(unix)]
#[test]
fn installed_packages_behind_a_link_are_read_through_it() {
    let fixture = ignoring("node_modules\n");
    let away = fixture.home.path().join("away");
    fs::create_dir(&away).expect("a folder");
    fs::write(away.join(".package-lock.json"), "one").expect("written");
    link(&away, fixture.root.join("node_modules"));
    let was = ignored(&fixture, &all()).installed();
    fs::write(away.join(".package-lock.json"), "two").expect("written");
    assert_ne!(ignored(&fixture, &all()).installed(), was);
}

fn refusal_of(fixture: &Fixture) -> String {
    let found = of(&fixture.look(), &all());
    found.err().map(|why| why.0).unwrap_or_default()
}

#[test]
fn a_linked_package_outside_the_checkout_means_a_fresh_run() {
    let fixture = ignoring("node_modules\n");
    fixture.write("node_modules/.package-lock.json", "one");
    let away = fixture.home.path().join("away");
    for folder in ["own", "node_modules/stored"] {
        fs::create_dir_all(away.join(folder)).expect("a folder");
    }
    fs::create_dir(fixture.root.join("node_modules/@app")).expect("a folder");
    link(
        fixture.root.join("src"),
        fixture.root.join("node_modules/inside"),
    );
    let stored = away.join("node_modules/stored");
    link(stored, fixture.root.join("node_modules/@app/stored"));
    ignored(&fixture, &all());
    for name in ["node_modules/plain", "node_modules/@app/scoped"] {
        link(away.join("own"), fixture.root.join(name));
        let why = refusal_of(&fixture);
        assert!(
            why.contains(name) && why.contains("outside the checkout"),
            "{why}"
        );
        crate::test_temp::remove_folder_link(&fixture.root.join(name));
    }
}

#[test]
fn packages_above_the_checkout_count_for_the_names_it_lacks() {
    let fixture = ignoring("node_modules\n");
    let above = fixture.home.path().join("node_modules");
    let install = |folder: &Path, name: &str, lock: &str| {
        fs::create_dir_all(folder.join(name)).expect("a package");
        fs::write(folder.join(".package-lock.json"), lock).expect("written");
    };
    let none = ignored(&fixture, &all()).installed();
    install(&above, "vite", "one");
    let one = ignored(&fixture, &all()).installed();
    assert_ne!(one, none);
    install(&above, "vite", "two");
    assert_ne!(ignored(&fixture, &all()).installed(), one);
    assert_eq!(
        ignored(&fixture, &Wanted::default()).installed(),
        none,
        "for Node alone"
    );
    install(&fixture.root.join("node_modules"), "vite", "own");
    let own = ignored(&fixture, &all()).installed();
    install(&above, "vite", "three");
    assert_eq!(
        ignored(&fixture, &all()).installed(),
        own,
        "the nearer one wins"
    );
    install(&above, "other", "four");
    assert_ne!(ignored(&fixture, &all()).installed(), own);
}

#[test]
fn an_environment_is_known_by_its_config_file_and_not_by_its_name() {
    let fixture = ignoring("");
    install(&fixture, "one");
    for name in ["tools/py312", ".tox/py"] {
        let at = fixture.root.join(name);
        fs::create_dir_all(at.parent().expect("a parent")).expect("a folder");
        fs::rename(fixture.root.join(".venv"), &at).expect("renamed");
        let home = fixture.look().python_environment(&at, until());
        let was = (ignored(&fixture, &all()).installed(), home.expect("read"));
        let record = at.join("lib/python3.13/site-packages/pytest-9.dist-info/RECORD");
        fs::write(record, "pytest/__init__.py,sha256=two,10\n").expect("written");
        let home = fixture.look().python_environment(&at, until());
        assert_ne!(home.expect("read"), was.1, "{name}");
        let seen = ignored(&fixture, &all()).installed() != was.0;
        assert_eq!(
            seen,
            name != ".tox/py",
            "a cache counts only for who runs from it"
        );
        fs::remove_dir_all(&at).expect("removed");
        install(&fixture, "one");
    }
}

#[test]
fn an_environment_that_reads_code_from_elsewhere_means_a_fresh_run() {
    let site = ".venv/lib/python3.13/site-packages";
    let away = |fixture: &Fixture| format!("{}2", fixture.root.display());
    type Plant = (&'static str, fn(&str) -> String);
    let plants: [Plant; 6] = [
        ("app.pth", |away| format!("import sys\n{away}\n")),
        ("__editable___app_finder.py", |away| {
            format!("MAPPING = {{'app': '{away}'}}")
        }),
        ("old.egg-link", |away| format!("{away}\n.")),
        ("app-1.dist-info/direct_url.json", |away| {
            direct_url(away, true)
        }),
        ("old.egg-info", |_| String::new()),
        ("../../../pyvenv.cfg", |_| {
            "include-system-site-packages = true".into()
        }),
    ];
    for (file, text) in plants {
        let fixture = ignoring("");
        install(&fixture, "one");
        fs::create_dir(away(&fixture)).expect("a folder");
        assert_eq!(refusal_of(&fixture), "");
        fixture.write(&format!("{site}/{file}"), &text(&away(&fixture)));
        assert_ne!(refusal_of(&fixture), "", "{file}");
    }
    // A package that was copied from a folder is what its record says.
    let fixture = ignoring("");
    install(&fixture, "one");
    let url = direct_url(&away(&fixture), false);
    fixture.write(&format!("{site}/app-1.dist-info/direct_url.json"), &url);
    assert_eq!(refusal_of(&fixture), "");
}

#[test]
fn a_system_python_counts_by_the_names_and_times_of_its_packages() {
    let fixture = ignoring("");
    let home = fixture.home.path().join("python");
    let site = home.join("lib/python3.13/site-packages");
    let programs = [home.join("bin/python3")];
    let look = fixture.look();
    let state = || look.system_python(&programs, None, until());
    assert!(state().is_err(), "its packages are not known");
    fs::create_dir_all(site.join("six")).expect("a folder");
    let was = state().expect("read");
    assert_eq!(state(), Ok(was));
    fs::create_dir(site.join("yaml")).expect("a folder");
    assert_ne!(state(), Ok(was));
}

#[test]
fn a_named_file_inside_generated_code_shares_the_listing_and_keeps_its_siblings() {
    let fixture = ignoring("node_modules\n");
    let folder = "node_modules/.generated";
    fixture.write("node_modules/.package-lock.json", "{}");
    fixture.write("node_modules/.generated/one.js", "named");
    let sibling = "node_modules/.generated/two.log";
    fixture.write(sibling, "before");
    let wanted = Wanted {
        also: crate::globs::tests::globs(&["node_modules/.generated/one.js"]),
        ..all()
    };
    IGNORED_LISTS.take();
    let before = ignored(&fixture, &wanted);
    let listed = IGNORED_LISTS.take();
    assert_eq!(
        listed.iter().filter(|name| *name == folder).count(),
        1,
        "{listed:?}"
    );
    fixture.write(sibling, "after");
    assert_ne!(before.files(), ignored(&fixture, &wanted).files());
}
