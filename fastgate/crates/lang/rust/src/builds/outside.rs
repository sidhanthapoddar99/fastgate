//! Cargo target folders outside the checkout, which every checkout with the same settings builds into.

use super::cargo_config::{Config, TARGET, TARGET_CONFIG, env};
use super::native_settings;
use fastgate_base::path::lexical;
use fastgate_workspace::config::Run;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A hint for each target folder outside the checkout at `root` that settings of `runs` name.
pub fn hints<'a>(
    root: &Path,
    runs: impl IntoIterator<Item = (&'a String, &'a Run)>,
) -> Vec<String> {
    let mut found: BTreeMap<(PathBuf, String), Vec<&str>> = BTreeMap::new();
    for (name, run) in runs {
        if let Some(place) = outside(root, run) {
            found.entry(place).or_default().push(name);
        }
    }
    found
        .iter()
        .map(|((folder, setting), names)| hint(folder, setting, names))
        .collect()
}

/// The target folder of a Cargo run, when a setting puts it outside the checkout, and that setting.
/// A config that cannot be read is the run's own error.
fn outside(root: &Path, run: &Run) -> Option<(PathBuf, String)> {
    let (_, explicit) = native_settings(run)?;
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let (folder, setting) = match explicit {
        Some(path) => (cwd.join(path), "its `target-dir`".to_owned()),
        None => {
            let variable = [TARGET, TARGET_CONFIG]
                .into_iter()
                .find(|key| env(&run.env, key).is_some());
            let folder = Config::read(cwd, &run.env).ok()?.target_dir()?;
            let setting = variable.map_or_else(
                || "`build.target-dir` in Cargo's config".to_owned(),
                |key| format!("`{key}`"),
            );
            (folder, setting)
        }
    };
    let folder = lexical(&folder);
    let real = fastgate_base::path::canonical(root).ok();
    let inside = [Some(root), real.as_deref()]
        .into_iter()
        .flatten()
        .any(|root| folder.starts_with(root));
    (!inside).then_some((folder, setting))
}

fn hint(folder: &Path, setting: &str, names: &[&str]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
    let (word, verb) = if names.len() == 1 {
        ("target", "builds")
    } else {
        ("targets", "build")
    };
    format!(
        "{word} {} {verb} into `{}`, outside this checkout, because of {setting}. Checkouts that \
         build into one folder compile each other's crates again and replace each other's \
         programs. Remove the setting, so that each checkout has its own folder, or give each \
         checkout another path",
        names.join(", "),
        folder.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn found(root: &Path, target_dir: Option<&str>, env: &[(&str, &str)]) -> Vec<String> {
        let mut run = super::super::tests::runner();
        if let fastgate_workspace::config::RunKind::Rust(test) = &mut run.kind {
            test.build.target_dir = target_dir.map(str::to_owned);
        }
        // Cargo's home and variables of the machine must not decide a test.
        let home = root.join("home").to_string_lossy().into_owned();
        run.env.insert("CARGO_HOME".into(), home);
        let own = env
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()));
        run.env.extend(own);
        hints(root, [(&"one".to_owned(), &run), (&"two".to_owned(), &run)])
    }

    #[test]
    fn a_target_folder_outside_the_checkout_is_named_with_its_setting() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("checkout");
        fs::create_dir_all(root.join(".cargo")).expect("dirs");
        let shared = temp.path().join("shared");
        let shared = shared.to_str().expect("UTF-8");
        let named = |text: &[String], setting: &str| {
            let [text] = text else {
                panic!("one hint for one folder: {text:?}")
            };
            let start = format!("targets `one`, `two` build into `{shared}`");
            assert!(text.starts_with(&start), "{text}");
            assert!(text.contains(&format!("because of {setting}.")), "{text}");
        };
        named(&found(&root, Some(shared), &[]), "its `target-dir`");
        named(&found(&root, Some("../shared"), &[]), "its `target-dir`");
        named(
            &found(&root, None, &[(TARGET, shared)]),
            "`CARGO_TARGET_DIR`",
        );
        let config = format!("[build]\ntarget-dir = '{shared}'\n");
        fs::write(root.join(".cargo/config.toml"), config).expect("config");
        named(
            &found(&root, None, &[]),
            "`build.target-dir` in Cargo's config",
        );
    }

    #[test]
    fn a_target_folder_inside_the_checkout_gives_no_hint() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("checkout");
        fs::create_dir(&root).expect("dir");
        let inside = root.join("deep/target");
        let inside = inside.to_str().expect("UTF-8");
        for target_dir in [Some("target"), Some("deep/../target"), Some(inside)] {
            assert_eq!(found(&root, target_dir, &[]), Vec::<String>::new());
        }
        assert_eq!(
            found(&root, None, &[(TARGET, inside)]),
            Vec::<String>::new()
        );
    }
}
