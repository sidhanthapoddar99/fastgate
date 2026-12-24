//! The tracked inventory and exact argument expansion of a file-grain command target.

use fastgate_base::fs::Beneath;
use fastgate_base::path::checkout_label as label;
use fastgate_workspace::config::PerFile;
use std::path::Path;

mod execute;
pub(crate) use execute::{Completed, Launch};

/// The inventory a supervised job must judge.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub files: Vec<String>,
}

impl Plan {
    pub(crate) fn verify(&self) -> Result<(), &'static str> {
        if !ordered(&self.files) || self.files.iter().any(|file| !label(file)) {
            return Err("the per-file inventory is not a unique ordered list of checkout paths");
        }
        Ok(())
    }

    pub(crate) fn recheck(&self, root: &Path, settings: &PerFile) -> Result<(), String> {
        let current = tracked_paths(root)
            .and_then(|tracked| inventory(root, &tracked, settings))
            .map_err(|why| format!("the tracked test inventory could not be rechecked: {why}"))?;
        if current != self.files {
            return Err("the tracked test inventory changed while the target ran".into());
        }
        Ok(())
    }
}

/// The checkout-relative paths in the Git index, before the per-file selection. The index alone
/// says what Git tracks, so a listing the process kept of the same index answers too.
pub fn tracked_paths(root: &Path) -> Result<Vec<String>, String> {
    fastgate_workspace::git::Repo::open_kept(root)
        .and_then(|repo| repo.tracked())
        .map_err(|why| why.cause)
}

fn ordered(files: &[String]) -> bool {
    files.windows(2).all(|pair| pair[0] < pair[1])
}

/// Select tracked regular files, looking only beneath the pinned checkout directory.
/// A deletion may still be in the index. Other unreadable entries refuse the inventory.
pub fn inventory(
    root: &Path,
    tracked: &[String],
    settings: &PerFile,
) -> Result<Vec<String>, String> {
    let matcher = settings.matcher()?;
    let checkout =
        Beneath::open(root).map_err(|why| format!("the checkout could not be opened: {why}"))?;
    let mut selected = Vec::new();
    for file in tracked.iter().filter(|file| matcher.is_match(file)) {
        if !label(file) {
            return Err(format!("{file:?} is not a checkout-relative file label"));
        }
        match checkout.regular(Path::new(file)) {
            Ok(None) => continue,
            Ok(Some(true)) => (),
            Ok(Some(false)) => {
                return Err(format!(
                    "tracked file {file:?} is not a readable regular file"
                ));
            }
            Err(why) => return Err(format!("tracked file {file:?} could not be read: {why}")),
        }
        selected.push(file.clone());
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

/// Replace the exact file word with an absolute path, independent of the configured directory.
pub fn argv(root: &Path, file: &str, settings: &PerFile) -> Result<Vec<String>, String> {
    argv_with_report(root, file, settings, None)
}

pub(crate) fn argv_with_report(
    root: &Path,
    file: &str,
    settings: &PerFile,
    report: Option<&str>,
) -> Result<Vec<String>, String> {
    if !root.is_absolute() || !label(file) {
        return Err("a per-file argument must be a file label in the checkout".into());
    }
    let path = root.join(file);
    let file = path
        .to_str()
        .ok_or("the file argument's checkout path is not UTF-8")?;
    Ok(settings
        .argv
        .iter()
        .map(|word| {
            if word == "{file}" {
                file.to_owned()
            } else if let Some(report) = report {
                word.replace(super::JUNIT_PLACEHOLDER, report)
            } else {
                word.clone()
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_skips_absent_index_entries_and_refuses_directory_operands() {
        let checkout = tempfile::tempdir().expect("checkout");
        let root = checkout.path();
        std::fs::write(root.join("file.spec"), "").expect("file");
        std::fs::create_dir(root.join("folder.spec")).expect("folder");
        let settings = PerFile {
            files: vec!["*.spec".into()],
            argv: vec!["runner".into(), "{file}".into()],
            junit: false,
            parallel: true,
        };
        assert_eq!(
            inventory(
                root,
                &["missing.spec".into(), "file.spec".into()],
                &settings
            )
            .unwrap(),
            ["file.spec"]
        );
        assert!(inventory(root, &["folder.spec".into()], &settings).is_err());
    }
}
