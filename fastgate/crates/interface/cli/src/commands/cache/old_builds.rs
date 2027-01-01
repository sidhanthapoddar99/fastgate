//! The build folders in fastgate's home, and the old versions of crates in Cargo's folders for
//! incremental builds: what `fastgate cache` shows and removes of them, and the parts of which the
//! daily look is made.

use fastgate_base::format;
use fastgate_base::fs::upkeep::{Look, Pruned, Rule as Upkeep};
use fastgate_lang_cmake::folders::{self as cmake, Shared};
use fastgate_lang_rust::builds::lane::Lanes;
use fastgate_lang_rust::builds::old::{self, Cleaned, Folder, Rule, Size};
use fastgate_lint::run::folders as lint;
use fastgate_store::CacheShare;
use fastgate_workspace::config::keys::global::RetentionSection;
use fastgate_workspace::config::{Config, Find, LoadOptions, Run, RunKind};
use std::path::{Path, PathBuf};

/// What went of the builds of one project.
pub(super) struct Gone {
    pub(super) lanes: Pruned,
    pub(super) cmake: Pruned,
    pub(super) shared: Option<Shared>,
    pub(super) lint: Pruned,
}

/// What a cleanup takes beside the builds that nobody needs. A folder that a run has never goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Also {
    Nothing,
    /// Each build lane, because a person asks for it.
    Lanes,
    /// And each folder of an older fastgate, because the disk has too little space left.
    LanesAndOlder,
}

/// Where the builds of one project are in its `cache`.
pub(super) struct Builds {
    pub(super) lanes: Lanes,
    pub(super) cmake: PathBuf,
    pub(super) lint: PathBuf,
}

impl Builds {
    pub(super) fn at(cache: &Path) -> Self {
        let share = |share: CacheShare| cache.join(share.name());
        Self {
            lanes: Lanes::at(share(CacheShare::Lanes)),
            cmake: share(CacheShare::Cmake),
            lint: share(CacheShare::Lint),
        }
    }

    /// Removes those that nobody needs, and what goes `also`.
    pub(super) fn clean(&self, also: Also, look: &mut Look) -> Gone {
        let of_lanes = Upkeep {
            all: also != Also::Nothing,
            ..Upkeep::OWNED
        };
        let lanes = self.lanes.clean(&of_lanes, look);
        let (cmake, shared) = cmake::clean(&self.cmake, look);
        Gone {
            lanes,
            cmake,
            shared,
            lint: lint::clean(&self.lint, also == Also::LanesAndOlder, look),
        }
    }

    /// Whether a prune that takes `also` would free something here. The `look` is a preview.
    pub(super) fn prunes(&self, also: Also, look: &mut Look) -> bool {
        let gone = self.clean(also, look);
        let frees = |it: Pruned| it.of_parts > 0 || it.folders.iter().any(|dir| dir.bytes > 0);
        gone.shared.is_some_and(|it| it.bytes > 0)
            || [gone.lanes, gone.cmake, gone.lint].into_iter().any(frees)
    }

    /// Every folder of builds, with the rule by which it goes.
    pub(super) fn folders(&self) -> Vec<(PathBuf, Upkeep<'static>)> {
        let owned = [
            self.lanes.dirs(),
            cmake::folders(&self.cmake),
            lint::owned(&self.lint),
        ];
        let owned = owned.into_iter().flatten().map(|dir| (dir, Upkeep::OWNED));
        owned.chain(lint::older(&self.lint)).collect()
    }

    /// Cargo's folders among them.
    pub(super) fn cargo(&self) -> Vec<Folder> {
        [old::of_lanes(&self.lanes), old::of_lints(&self.lint)].concat()
    }
}

/// The runs of `targets` and of their parts that build with Cargo.
pub(crate) fn cargo_runs<'a>(config: &'a Config, targets: &[String]) -> Vec<&'a Run> {
    let runs = targets.iter().filter_map(|name| config.runs.get(name));
    runs.flat_map(|run| match &run.kind {
        RunKind::Parts(parts) => cargo_runs(config, parts),
        _ => vec![run],
    })
    .filter(|run| fastgate_lang_rust::builds::native(run))
    .collect()
}

/// The automatic cleanup's rule from the global settings, or `None` when it is off.
pub(super) fn automatic(retention: &RetentionSection) -> Option<Rule> {
    (retention.old_builds_after_days > 0).then_some(Rule {
        after_days: retention.old_builds_after_days,
        keep: retention.old_builds_keep,
    })
}

/// The rule `cache status` and `cache prune` follow: the settings', and the default age when the
/// automatic cleanup is off, because a person who asks for a prune wants one.
pub(super) fn by_hand(retention: &RetentionSection) -> Rule {
    automatic(retention).unwrap_or(Rule {
        after_days: RetentionSection::default().old_builds_after_days,
        keep: retention.old_builds_keep,
    })
}

/// Cargo's build folders in the checkout around the current folder: those of its project's targets,
/// and those of the Cargo workspace there.
fn here() -> Vec<Folder> {
    let Ok(dir) = std::env::current_dir() else {
        return Vec::new();
    };
    let mut folders = old::around(&dir);
    let options = LoadOptions::files_only(Find::Upward(dir));
    if let Ok(loaded) = fastgate_workspace::config::load(&options) {
        let all: Vec<String> = loaded.config.runs.keys().cloned().collect();
        let runs = cargo_runs(&loaded.config, &all);
        let mut of_project = old::of_checkout(&loaded.root, runs);
        of_project.retain(|folder| !folders.contains(folder));
        folders.extend(of_project);
    }
    folders
}

/// `removed 3.1 GiB of old incremental Rust builds in /home/me/project/target`.
pub(super) fn removed(cleaned: &Cleaned) -> String {
    format!(
        "removed {} of old incremental Rust builds in {}{}",
        format::bytes(cleaned.bytes),
        cleaned.folder,
        rest(cleaned.unfinished),
    )
}

pub(super) fn rest(unfinished: bool) -> &'static str {
    match unfinished {
        true => ". The next run removes the rest",
        false => "",
    }
}

/// Adds to `cache status` what the checkout around the current folder and the projects' `builds`
/// hold.
pub(super) fn status(text: &mut String, builds: &[Builds], rule: Rule) -> Vec<Size> {
    let folders = here()
        .into_iter()
        .chain(builds.iter().flat_map(Builds::cargo));
    let mut sizes: Vec<Size> = folders.map(|folder| folder.size(rule)).collect();
    sizes.retain(|size| size.bytes + size.old_bytes > 0);
    text.extend(sizes.iter().map(|size| line(size) + "\n"));
    sizes
}

/// Removes the old versions in the checkout around the current folder, or without `apply` only says
/// what would go. A lane's go with the lane.
pub(super) fn prune(text: &mut String, apply: bool, set: &RetentionSection) -> Vec<Cleaned> {
    let mut all = Vec::new();
    let rule = by_hand(set);
    for folder in here() {
        let mut cleaned = if apply {
            folder.clean(None, rule)
        } else {
            let size = folder.size(rule);
            Cleaned {
                folder: size.folder,
                bytes: size.old_bytes,
                versions: size.old_versions,
                ..Cleaned::default()
            }
        };
        let trimmed = folder.trim(set.checkout_builds, None, apply, None);
        let (size, trim) = (trimmed.size, trimmed.cleaned);
        cleaned.busy |= trim.busy;
        cleaned.unfinished |= trim.unfinished;
        cleaned.failed.extend(trim.failed);
        cleaned.versions += if apply {
            trim.versions
        } else {
            size.old_versions
        };
        cleaned.bytes += if apply { trim.bytes } else { size.old_bytes };
        if cleaned.versions > 0 {
            let did = if apply { "Removed" } else { "Would remove" };
            let (count, bytes) = (cleaned.versions, cleaned.bytes);
            let folder = &cleaned.folder;
            *text += &format!("{did} {count} old Rust builds in {folder} ({bytes} bytes).\n");
        }
        if cleaned.busy {
            let folder = &cleaned.folder;
            *text += &format!("Kept old Rust builds in {folder}, because a build uses it.\n");
        }
        all.push(cleaned);
    }
    all.retain(|it| it.versions > 0 || it.busy || !it.failed.is_empty());
    all
}

/// `incremental Rust builds in /home/me/project/target — 2147483648 bytes, 1073741824 of them old`.
fn line(size: &Size) -> String {
    let Size {
        folder,
        bytes,
        old_bytes,
        ..
    } = size;
    format!("Rust builds in {folder} — {bytes} bytes, {old_bytes} of them old")
}

/// What a person reads when a build folder is too large to measure after an answer.
pub(super) fn unmeasured(folder: &str) -> String {
    format!(
        "{folder} is too large to measure after a run, so nothing there was trimmed. Run fastgate cache prune --apply to trim it."
    )
}

/// The size is from before cleanup. A soft limit never forces the newest unit out.
pub(super) fn large(size: &Size, cleaned: &Cleaned, limit: u64) -> String {
    let bytes = format::bytes(size.bytes);
    let folder = &size.folder;
    let space = format!("removed {} of older copies", format::bytes(cleaned.bytes));
    let over = if size.bytes.saturating_sub(cleaned.bytes) > limit {
        " Still above the limit."
    } else {
        ""
    };
    format!(
        "Rust builds in {folder} used {bytes}, {space}.{over} Run cargo clean --workspace to free more."
    )
}
