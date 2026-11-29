//! The `case` arms of Studio's path functions, read from the checkout's own targets.sh, and a
//! made-up nested path for each arm whose shell star crosses folders.
//!
//! A shell `case` star matches `/` too, so `apps/x/*` matches `apps/x/a/b`. A glob star does not,
//! which is why the port writes `**`. For each arm with a star, the made-up path puts a nested
//! folder chain where each star is, and both tools must agree on it.

/// The functions whose arms decide selection.
pub const FUNCTIONS: &[&str] = &["docs_path", "path_owner", "ctl_reads"];

/// What a star becomes in a made-up path: two nested folders and a name.
pub const NESTED: &str = "fg-parity/deep/x";

/// One pattern of one `case` arm: the function, the line in the joined text, and the pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    pub function: String,
    pub line: usize,
    pub pattern: String,
}

/// The text with backslash continuations joined, so each arm's patterns sit on one line.
pub fn joined(targets_sh: &str) -> String {
    targets_sh.replace("\\\n", "")
}

/// Every arm pattern with a star in the named functions, in file order. The catch-all `*` is left
/// out, because it is the fallback, not a rule.
pub fn star_arms(targets_sh: &str) -> Vec<Arm> {
    arms_where(targets_sh, |p| p.contains('*') && p != "*")
}

/// Every arm pattern with no shell wildcard, in file order: each names one path, which may no
/// longer exist, so a check of tracked files alone would never try it.
pub fn literal_arms(targets_sh: &str) -> Vec<Arm> {
    arms_where(targets_sh, |p| !p.contains(['*', '?', '[']))
}

/// The arm patterns of the named functions that `keep` accepts. A pattern built from a variable
/// or holding a quote or a space is left out, because no plain path stands for it.
fn arms_where(targets_sh: &str, keep: impl Fn(&str) -> bool) -> Vec<Arm> {
    let mut out = Vec::new();
    let mut function: Option<String> = None;
    for (line, text) in joined(targets_sh).lines().enumerate() {
        let t = text.trim();
        if let Some(name) = t.strip_suffix("() {") {
            function = FUNCTIONS.contains(&name).then(|| name.to_string());
            continue;
        }
        if t == "}" {
            function = None;
            continue;
        }
        let Some(f) = &function else { continue };
        if t.starts_with('#') || t.starts_with("case ") || t.starts_with("esac") {
            continue;
        }
        let Some((patterns, _)) = t.split_once(')') else {
            continue;
        };
        for p in patterns.split('|') {
            let p = p.trim();
            if !p.is_empty() && keep(p) && !p.contains(['$', '"', ' ']) {
                out.push(Arm {
                    function: f.clone(),
                    line,
                    pattern: p.to_string(),
                });
            }
        }
    }
    out
}

/// The patterns of [`star_arms`].
pub fn star_patterns(targets_sh: &str) -> Vec<String> {
    star_arms(targets_sh)
        .into_iter()
        .map(|a| a.pattern)
        .collect()
}

/// The joined text with this one pattern replaced by one no path matches, so the arm is gone for
/// that pattern and its other patterns stay.
pub fn without(targets_sh: &str, arm: &Arm) -> String {
    let mut lines: Vec<String> = joined(targets_sh).lines().map(String::from).collect();
    let text = &lines[arm.line];
    let (patterns, rest) = text.split_once(')').expect("an arm line");
    let kept: Vec<String> = patterns
        .split('|')
        .map(|p| {
            if p.trim() == arm.pattern {
                p.replace(&arm.pattern, "fg-parity-removed-arm")
            } else {
                p.to_string()
            }
        })
        .collect();
    lines[arm.line] = format!("{}){rest}", kept.join("|"));
    lines.join("\n") + "\n"
}

/// Paths for arms whose made-up nested path gets the same answer without them: an earlier or wider
/// arm decides it alike, so only a path that this arm alone decides proves the port.
pub const CHOSEN_PATHS: &[(&str, &str)] = &[
    // An `apps/` README is documentation only through this arm; `apps/*` keeps it out otherwise.
    ("*/AGENTS.md", "apps/fg-parity/deep/AGENTS.md"),
    ("*/CLAUDE.md", "apps/fg-parity/deep/CLAUDE.md"),
    ("*/README.md", "apps/fg-parity/deep/README.md"),
    // Markdown under apps/ is code to a suite only through this arm; `*.md` takes it otherwise.
    ("apps/*", "apps/fg-parity/deep/x.md"),
    // A listed file picks the focused suite; any other file falls to the wider web-shared arm.
    (
        "apps/packages/web-shared/ui/primitives/radial-tool-menu/*",
        "apps/packages/web-shared/ui/primitives/radial-tool-menu/geometry.ts",
    ),
    // An owned path, so the ctl read shows as an added target instead of vanishing in a fallback.
    (
        "apps/*/package.json",
        "apps/web-admin/fg-parity/deep/package.json",
    ),
    ("apps/*/bun.lock", "apps/web-admin/fg-parity/deep/bun.lock"),
    (
        "apps/packages/documents/*/core/Cargo.toml",
        "apps/packages/documents/vector/fg-parity/deep/core/Cargo.toml",
    ),
    (
        "apps/packages/documents/jacquard-design/web/*.native.test.*",
        "apps/packages/documents/jacquard-design/web/src/layout/new.native.test.dir/child.ts",
    ),
    (
        "apps/packages/documents/*/vendor/*",
        "apps/packages/documents/vector/deep/vendor/lib/x",
    ),
];

/// Arms no path can prove, because Studio's answer is the same without them: each picks a focused
/// owner whose only reach is the suite the wider family arm picks, so both end in the same targets.
pub const UNOBSERVABLE: &[&str] = &[
    "apps/packages/documents/vector/crates/model/*",
    "apps/packages/documents/vector/crates/trace-source/*",
    "apps/packages/documents/vector/crates/trace/*",
    "apps/packages/documents/vector/crates/editing/*",
    "apps/packages/documents/jacquard-design/crates/indexed/*",
    "apps/packages/documents/jacquard-design/crates/floats/*",
    "apps/packages/documents/jacquard-design/crates/artwork/*",
    "apps/packages/documents/jacquard-design/crates/assembly/*",
];

/// The made-up nested path for one pattern.
pub fn nested_path(pattern: &str) -> String {
    pattern.replace('*', NESTED)
}

/// The path that stands for one arm: a chosen one, else the made-up nested path.
pub fn arm_path(pattern: &str) -> String {
    CHOSEN_PATHS
        .iter()
        .find(|(p, _)| *p == pattern)
        .map_or_else(|| nested_path(pattern), |(_, path)| (*path).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arms_with_stars_are_found_across_continued_lines() {
        let sh = "path_owner() {\n  case \"$1\" in\n    a/*|b) echo a ;;\n    c|\\\n    d/*.md) echo c ;;\n    *) return 1 ;;\n  esac\n}\nother() {\n  case x in e/*) ;; esac\n}\n";
        assert_eq!(star_patterns(sh), ["a/*", "d/*.md"]);
        assert_eq!(nested_path("d/*.md"), "d/fg-parity/deep/x.md");
        let arms = star_arms(sh);
        let gone = without(sh, &arms[0]);
        assert!(gone.contains("fg-parity-removed-arm|b) echo a"), "{gone}");
        let gone = without(sh, &arms[1]);
        assert!(
            gone.contains("c|    fg-parity-removed-arm) echo c"),
            "{gone}"
        );
    }
}
