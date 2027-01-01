//! Whether the target folder that the settings of a Cargo run name lies in the checkout. Every
//! checkout with the same settings builds into one that lies outside.

use super::cargo_config::{Config, TARGET, TARGET_CONFIG, env};
use super::native_settings;
use fastgate_base::path::{canonical, lexical};
use fastgate_base::ram_builds;
use fastgate_workspace::config::Run;
use std::collections::BTreeMap;
use std::io::ErrorKind;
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
            let folder = Config::read(cwd, &run.env).ok()?.target_dir()?;
            let setting = variable(run).map_or_else(
                || "`build.target-dir` in Cargo's config".to_owned(),
                |key| format!("`{key}`"),
            );
            (folder, setting)
        }
    };
    (!written_inside(root, &folder)).then(|| (lexical(&folder), setting))
}

/// The variable that names the target folder of a run without a `target-dir`.
fn variable(run: &Run) -> Option<&'static str> {
    [TARGET, TARGET_CONFIG]
        .into_iter()
        .find(|key| env(&run.env, key).is_some())
}

/// Whether that variable comes from the shell that started fastgate and not from the run's settings.
pub(super) fn named_by_the_shell(run: &Run) -> bool {
    variable(run).is_some_and(|key| fastgate_base::env::lookup(&run.env, key).is_none())
}

/// Whether `folder` lies in the checkout at `root` as the two are written, links aside.
fn written_inside(root: &Path, folder: &Path) -> bool {
    let (folder, real) = (lexical(folder), canonical(root).ok());
    let mut roots = [Some(root), real.as_deref()].into_iter().flatten();
    roots.any(|root| folder.starts_with(root))
}

/// The real path of a target folder in the checkout at `root`, or why it is not in there. One that
/// no build has made yet has its written path.
pub(super) fn inside(root: &Path, folder: &Path) -> Result<PathBuf, String> {
    let checkout = canonical(root).map_err(|why| why.to_string())?;
    match canonical(folder) {
        Ok(real) if real.starts_with(&checkout) => Ok(real),
        _ if !written_inside(root, folder) => Err(ram_builds::FOLDER_OUTSIDE.into()),
        Ok(_) => Err(ram_builds::FOLDER_LINK.into()),
        Err(why) if why.kind() == ErrorKind::NotFound => Ok(lexical(folder)),
        Err(why) => Err(format!("{}: {why}", folder.display())),
    }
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
