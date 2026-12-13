use super::*;
use crate::files::ignored::{Ignored, Wanted, Where};
use crate::globs::tests::globs;

fn all() -> Wanted {
    Wanted {
        node: true,
        python: true,
        vendor: true,
        built: Where::All,
        loose: Where::All,
        ..Wanted::default()
    }
}

fn ignoring(rules: &str) -> Fixture {
    let fixture = Fixture::new(&["src/a", "web/b"]);
    fixture.write(".gitignore", rules);
    fixture
}

fn ignored(fixture: &Fixture, wanted: &Wanted) -> Ignored {
    of(&fixture.look(), wanted).expect("read")
}

fn of(files: &Files, wanted: &Wanted) -> Result<Ignored, Unkeyable> {
    files.ignored(&files.ignored_entries(until())?, wanted, until())
}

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

#[test]
fn code_generated_into_installed_packages_counts_by_content() {
    let fixture = ignoring("node_modules\n");
    fixture.write("node_modules/.pnpm/lock.yaml", "one");
    let generated = [
        "node_modules/.prisma/client/index.js",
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
    let url = format!(r#"{{"url":"file://{root}","dir_info":{{"editable":true}}}}"#);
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
    // A package from a folder beside the checkout is another one, though the name begins alike.
    let site = ".venv/lib/python3.13/site-packages/__editable__.app.pth";
    let placed = |fixture: &Fixture, folder: &str| {
        fixture.write(site, &format!("{}{folder}", fixture.root.display()));
        ignored(fixture, &all()).installed()
    };
    install(&there, "one");
    assert_eq!(placed(&here, "/src"), placed(&there, "/src"));
    assert_ne!(placed(&here, "2/src"), placed(&there, "2/src"));
}

#[test]
fn a_rebuilt_folder_counts_by_content_up_to_5000_files_and_by_time_above() {
    let fixture = ignoring("dist\n");
    for n in 0..5000 {
        fs::create_dir_all(fixture.root.join("web/dist")).expect("a folder");
        fs::write(fixture.root.join(format!("web/dist/{n}")), "x").expect("written");
    }
    let files = || ignored(&fixture, &all()).files();
    let was = files();
    sleep(Duration::from_millis(10));
    fixture.write("web/dist/7", "x");
    assert_eq!(files(), was, "the same bytes");
    fixture.write("web/dist/7", "y");
    assert_ne!(files(), was);
    fixture.write("web/dist/more", "x");
    let many = files();
    assert_eq!(files(), many);
    sleep(Duration::from_millis(10));
    fixture.write("web/dist/4999", "x");
    assert_ne!(
        files(),
        many,
        "above the limit the time counts, and no file is left out"
    );
}

#[test]
fn a_folder_with_more_than_50000_entries_means_a_fresh_run() {
    let fixture = ignoring("dist\n");
    for n in 0..=50_000 {
        let path = fixture.root.join(format!("dist/{}/{n}", n % 100));
        if n < 100 {
            fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        }
        File::create(path).expect("made");
    }
    let files = fixture.look();
    let why = of(&files, &all()).err().expect("no key").0;
    assert!(
        why.starts_with("`dist/") && why.contains("more than 50,000 entries"),
        "{why}"
    );
    let small = Wanted::default();
    let found = of(&files, &small).expect("a Rust target does not look there");
    assert_eq!(found.unwatched, names(&["dist"]));
}

#[test]
fn a_runner_sees_only_what_it_asked_for() {
    let fixture = ignoring("node_modules\ndist\n*.so\n*.log\ndata/\n");
    let rust = Wanted {
        built: Where::Within(vec!["src".into()]),
        loose: Where::Within(vec!["src".into()]),
        ..Wanted::default()
    };
    let was = ignored(&fixture, &rust);
    for path in [
        "node_modules/.package-lock.json",
        "dist/a",
        "data/a",
        "web/b.so",
        "src/x.log",
    ] {
        fixture.write(path, "x");
    }
    let now = ignored(&fixture, &rust);
    assert_eq!(
        (now.installed(), now.files()),
        (was.installed(), was.files())
    );
    assert_eq!(now.unwatched, names(&["data", "dist", "node_modules"]));
    assert_eq!(ignored(&fixture, &all()).unwatched, names(&["data"]));
    fixture.write("src/c.so", "x");
    let beside = ignored(&fixture, &rust).files();
    assert_ne!(beside, was.files());
    fixture.write("src/dist/a", "x");
    assert_ne!(ignored(&fixture, &rust).files(), beside);
    let also = Wanted {
        also: globs(&["data"]),
        ..rust
    };
    let was = ignored(&fixture, &also);
    assert_eq!(was.unwatched, names(&["dist", "node_modules"]));
    fixture.write("data/a", "y");
    assert_ne!(ignored(&fixture, &also).files(), was.files());
}

#[test]
fn an_ignored_credential_file_counts_unopened_until_its_name_is_excluded() {
    let mut fixture = ignoring(".env\n");
    let was = ignored(&fixture, &all()).files();
    fixture.write(".env", "PORT=1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sealed = fs::Permissions::from_mode(0o0);
        fs::set_permissions(fixture.root.join(".env"), sealed).expect("sealed");
    }
    let now = ignored(&fixture, &all());
    assert_eq!(now.unopened, names(&[".env"]));
    assert_ne!(now.files(), was);
    fixture.exclude = [".env".into()].into();
    let lifted = ignored(&fixture, &all());
    assert_eq!((lifted.unopened.len(), lifted.files()), (0, was));
}

#[test]
fn a_run_that_changes_ignored_files_is_named_and_one_that_writes_the_same_is_not() {
    let fixture = ignoring("dist\nreport.xml\n");
    fixture.write("dist/a", "one");
    let files = fixture.look();
    let was = of(&files, &all()).expect("read");
    let moved = || was.moved(&of(&files, &all()).expect("read"));
    fixture.write("dist/a", "one");
    assert_eq!(moved(), names(&[]));
    fixture.write("dist/a", "two");
    fixture.write("report.xml", "x");
    assert_eq!(moved(), names(&["dist/a", "report.xml"]));
    assert_eq!(files.again(until()), Ok(()), "Git lists neither");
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
