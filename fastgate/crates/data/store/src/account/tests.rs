use super::*;
use crate::{Home, Located, Source};
use std::collections::{BTreeMap, BTreeSet};

fn own() -> PathBuf {
    account_home()
        .expect("the account's home")
        .join(crate::DEFAULT_DIR)
}

#[test]
fn a_test_build_never_opens_the_accounts_own_home() {
    for path in [own(), own().join("inside")] {
        let located = Located {
            path,
            source: Source::Default,
        };
        let refusals = [
            Home::open(&located).map(drop),
            Home::existing(&located).map(drop),
        ];
        for refusal in refusals {
            let d = refusal.expect_err("the account's home");
            assert!(d.cause.contains("never uses the account's own"), "{d:?}");
        }
    }
}

/// The environment of this test process either names a folder of its own or is refused.
#[test]
fn this_process_never_resolves_the_accounts_own_home() {
    if let Ok(located) = crate::locate() {
        assert!(!resolved(&located.path).starts_with(resolved(&own())));
    }
}

#[cfg(unix)]
#[test]
fn another_spelling_of_the_home_is_the_home() {
    let place = tempfile::tempdir().expect("place");
    let account = place.path().join("account/.fastgate");
    std::fs::create_dir_all(&account).expect("account");
    let link = place.path().join("link");
    std::os::unix::fs::symlink(place.path().join("account"), &link).expect("link");
    for home in [link.join(".fastgate"), link.join(".fastgate/new/deeper")] {
        outside(&home, &account).expect_err("the same folder");
    }
    for home in [link.join(".fastgate-other"), place.path().join("fixture")] {
        outside(&home, &account).expect("a folder of its own");
    }
}

type Manifests = BTreeMap<String, toml::Table>;

fn manifests() -> Manifests {
    // Crates sit one folder deep in a group folder: `crates/<group>/<crate>`.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates folder");
    let folders = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .expect("folder")
            .map(|entry| entry.expect("entry").path())
            .filter(|path| path.is_dir())
            .collect()
    };
    folders(crates)
        .iter()
        .flat_map(|group| folders(group))
        .map(|dir| dir.join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .map(|manifest| {
            let text = std::fs::read_to_string(manifest).expect("manifest");
            let doc: toml::Table = toml::from_str(&text).expect("a TOML manifest");
            let name = doc["package"]["name"].as_str().expect("name").to_owned();
            (name, doc)
        })
        .collect()
}

/// A manifest's dependencies of one kind, for every platform.
fn dependencies<'a>(doc: &'a toml::Table, kind: &str) -> Vec<(&'a String, &'a toml::Value)> {
    let platforms = doc.get("target").and_then(toml::Value::as_table);
    let platforms = platforms
        .into_iter()
        .flat_map(|t| t.values())
        .filter_map(|table| table.get(kind)?.as_table());
    let own = doc.get(kind).and_then(toml::Value::as_table);
    own.into_iter().chain(platforms).flatten().collect()
}

/// The features a manifest's `dev-dependencies` turn on, as `<package>/<feature>`.
fn for_tests(doc: &toml::Table) -> Vec<String> {
    let features = |dep: &toml::Value| dep.get("features").and_then(|f| f.as_array()).cloned();
    dependencies(doc, "dev-dependencies")
        .into_iter()
        .flat_map(|(name, dep)| {
            let on = features(dep).unwrap_or_default();
            on.into_iter()
                .filter_map(move |f| Some(format!("{name}/{}", f.as_str()?)))
        })
        .collect()
}

/// Whether `package`'s tests build this crate with its guard, through any chain of features.
fn guarded(all: &Manifests, package: &str) -> bool {
    let mut left = for_tests(&all[package]);
    let mut seen = BTreeSet::new();
    while let Some(on) = left.pop() {
        if on == "fastgate-store/test-home" {
            return true;
        }
        let Some((name, feature)) = on.split_once('/') else {
            continue;
        };
        let leads = all
            .get(name)
            .and_then(|doc| doc.get("features")?.get(feature)?.as_array());
        if seen.insert(on.clone()) {
            left.extend(leads.into_iter().flatten().filter_map(|f| {
                let f = f.as_str()?;
                Some(if f.contains('/') {
                    f.to_owned()
                } else {
                    format!("{name}/{f}")
                })
            }));
        }
    }
    false
}

/// A crate tested alone builds its dependencies with only the features it names, so every crate
/// that reaches this one, directly or through another, must turn the guard on for its tests.
#[test]
fn every_crate_that_reaches_this_one_turns_the_guard_on_for_its_tests() {
    let all = manifests();
    let mut reach = BTreeSet::from(["fastgate-store".to_owned()]);
    loop {
        let more: Vec<_> = all
            .iter()
            .filter(|(name, doc)| {
                let mut deps = dependencies(doc, "dependencies").into_iter();
                !reach.contains(*name) && deps.any(|(dep, _)| reach.contains(dep))
            })
            .map(|(name, _)| name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        reach.extend(more);
    }
    reach.remove("fastgate-store");
    assert!(
        reach.contains("fastgate") && reach.contains("fastgate-lang-go"),
        "the check read nothing: {reach:?}"
    );
    let open: Vec<_> = reach.iter().filter(|name| !guarded(&all, name)).collect();
    assert!(
        open.is_empty(),
        "their tests could reach the account's own home, because no dev-dependency turns on \
         `test-home` of fastgate-store: {open:?}"
    );
}
