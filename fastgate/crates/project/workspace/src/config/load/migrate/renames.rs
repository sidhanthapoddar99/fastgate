//! Old-to-new config key table and canonical key lookup.

pub(in crate::config) struct Rename {
    pub old: &'static [&'static str],
    pub new: &'static [&'static str],
    pub old_dotted: &'static str,
    pub new_dotted: &'static str,
    pub in_global: bool,
    pub in_project: bool,
}

pub(in crate::config) const RENAMES: &[Rename] = &[
    Rename {
        old: &["project", "id"],
        new: &["general", "id"],
        old_dotted: "project.id",
        new_dotted: "general.id",
        in_global: false,
        in_project: true,
    },
    Rename {
        old: &["project", "include"],
        new: &["general", "include"],
        old_dotted: "project.include",
        new_dotted: "general.include",
        in_global: false,
        in_project: true,
    },
    Rename {
        old: &["project", "show-insights"],
        new: &["general", "show-insights"],
        old_dotted: "project.show-insights",
        new_dotted: "general.show-insights",
        in_global: false,
        in_project: true,
    },
    Rename {
        old: &["defaults", "tier"],
        new: &["general", "tier"],
        old_dotted: "defaults.tier",
        new_dotted: "general.tier",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["defaults", "budget"],
        new: &["test", "budget"],
        old_dotted: "defaults.budget",
        new_dotted: "test.budget",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["defaults", "fail_fast"],
        new: &["test", "fail-fast"],
        old_dotted: "defaults.fail_fast",
        new_dotted: "test.fail-fast",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["rust", "build-once"],
        new: &["rust", "test", "build-once"],
        old_dotted: "rust.build-once",
        new_dotted: "rust.test.build-once",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["rust", "one-target"],
        new: &["rust", "test", "one-target"],
        old_dotted: "rust.one-target",
        new_dotted: "rust.test.one-target",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["rust", "test-profile", "opt-level"],
        new: &["rust", "test", "profile", "opt-level"],
        old_dotted: "rust.test-profile.opt-level",
        new_dotted: "rust.test.profile.opt-level",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["rust", "test-profile", "debug"],
        new: &["rust", "test", "profile", "debug"],
        old_dotted: "rust.test-profile.debug",
        new_dotted: "rust.test.profile.debug",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["rust", "test-profile", "incremental"],
        new: &["rust", "test", "profile", "incremental"],
        old_dotted: "rust.test-profile.incremental",
        new_dotted: "rust.test.profile.incremental",
        in_global: true,
        in_project: true,
    },
    Rename {
        old: &["builds", "ram-budget"],
        new: &["ram", "budget"],
        old_dotted: "builds.ram-budget",
        new_dotted: "ram.budget",
        in_global: true,
        in_project: false,
    },
    Rename {
        old: &["cache", "keep-days"],
        new: &["retention", "keep-days"],
        old_dotted: "cache.keep-days",
        new_dotted: "retention.keep-days",
        in_global: true,
        in_project: false,
    },
    Rename {
        old: &["cache", "max-pass-bytes"],
        new: &["retention", "max-pass-bytes"],
        old_dotted: "cache.max-pass-bytes",
        new_dotted: "retention.max-pass-bytes",
        in_global: true,
        in_project: false,
    },
    Rename {
        old: &["cache", "max-trace-bytes"],
        new: &["retention", "max-trace-bytes"],
        old_dotted: "cache.max-trace-bytes",
        new_dotted: "retention.max-trace-bytes",
        in_global: true,
        in_project: false,
    },
];

pub(in crate::config) struct EmptyTable {
    pub path: &'static [&'static str],
    pub old_dotted: &'static str,
    pub replacement: &'static str,
    pub in_global: bool,
    pub in_project: bool,
}

pub(in crate::config) const EMPTY_TABLES: &[EmptyTable] = &[
    EmptyTable {
        path: &["project"],
        old_dotted: "project",
        replacement: "`[general]`",
        in_global: true,
        in_project: true,
    },
    EmptyTable {
        path: &["defaults"],
        old_dotted: "defaults",
        replacement: "`[general]` and `[test]`",
        in_global: true,
        in_project: true,
    },
    EmptyTable {
        path: &["rust", "test-profile"],
        old_dotted: "rust.test-profile",
        replacement: "`[rust.test.profile]`",
        in_global: true,
        in_project: true,
    },
    EmptyTable {
        path: &["builds"],
        old_dotted: "builds",
        replacement: "`[ram]`",
        in_global: true,
        in_project: false,
    },
];

/// Maps a legacy dotted key (or `[testing]` spelling) to its canonical dotted key, when one exists.
pub(crate) fn canonical_key(key: &str) -> Option<String> {
    if let Some(rest) = key.strip_prefix("testing.") {
        return Some(format!("test.{rest}"));
    }
    if key == "testing" {
        return Some("test".into());
    }
    for rename in RENAMES {
        if rename.old_dotted == key {
            return Some(rename.new_dotted.to_owned());
        }
    }
    match key {
        "project" => Some("general".into()),
        "builds" => Some("ram".into()),
        "rust.test-profile" => Some("rust.test.profile".into()),
        _ => None,
    }
}
