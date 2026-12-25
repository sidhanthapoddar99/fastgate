//! What the project's config says to the suggestions, for everyone who works them out.

use fastgate_analytics::insights::{Configured, TargetSettings, TimeLimit};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use fastgate_workspace::select::SelectionKind;
use std::path::Path;

/// What the config says of its test targets now.
pub fn configured(loaded: &Loaded) -> Configured {
    let targets = loaded.config.runs.keys().filter_map(|name| {
        let of = loaded.config.model.targets.get(name)?;
        let report = loaded.target_settings_report(name)?;
        let written = |key: &str, ms: u64| {
            let place = report.sources.get(key)?;
            let file = Path::new(place.file.as_ref()?);
            let file = file.strip_prefix(&loaded.root).unwrap_or(file);
            let place = format!("`{}` line {}", file.display(), place.line?);
            Some(TimeLimit { ms, place })
        };
        let set = &report.settings.run;
        let settings = TargetSettings {
            timeout: written("timeout", set.timeout_ms),
            budget: set.budget_ms.and_then(|ms| written("budget", ms)),
            opt_in: of.selection == SelectionKind::OptIn,
        };
        Some((name.clone(), settings))
    });
    Configured {
        targets: targets.collect(),
    }
}

/// The same of the checkout at `worktree`. `None` when it is gone, or when its config does not load.
pub fn configured_at(worktree: &Path) -> Option<Configured> {
    let options = LoadOptions::files_only(Find::Upward(worktree.to_owned()));
    let there = worktree.is_dir().then(|| load(&options))?;
    Some(configured(&there.ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_says_which_limits_its_project_wrote_and_where() {
        let root = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let file = root.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        assert!(configured_at(&root.path().join("gone")).is_none());
        write(".fastgate/fastgate.yaml", "id: p\n");
        write(
            ".fastgate/boundaries/all.yaml",
            "paths: [\"**\"]\ncustom:\n  t: { type: test, run: [\"true\"], limit: 45m }\n  \
             u: { type: test, run: [\"true\"] }\n",
        );
        let of = configured_at(root.path()).expect("a config").targets;
        let limit = |name: &str| of[name].timeout.as_ref();
        assert_eq!(limit("all.t").map(|limit| limit.ms), Some(45 * 60_000));
        let place = &limit("all.t").expect("a limit").place;
        assert!(place.contains("boundaries/all.yaml"), "{place}");
        assert!(
            limit("all.u").is_none(),
            "fastgate's own limit is no choice"
        );
    }
}
