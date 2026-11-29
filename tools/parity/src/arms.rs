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

/// Every arm pattern with a star in the named functions, in file order. The catch-all `*` is left
/// out, because it is the fallback, not a rule.
pub fn star_patterns(targets_sh: &str) -> Vec<String> {
    let joined = targets_sh.replace("\\\n", "");
    let mut out = Vec::new();
    let mut inside = false;
    for line in joined.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_suffix("() {") {
            inside = FUNCTIONS.contains(&name);
            continue;
        }
        if t == "}" {
            inside = false;
            continue;
        }
        if !inside || t.starts_with('#') || t.starts_with("case ") || t.starts_with("esac") {
            continue;
        }
        let Some((patterns, _)) = t.split_once(')') else {
            continue;
        };
        for p in patterns.split('|') {
            let p = p.trim();
            if p.contains('*') && p != "*" && !p.contains(['$', '"', ' ']) {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// The made-up nested path for one pattern.
pub fn nested_path(pattern: &str) -> String {
    pattern.replace('*', NESTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arms_with_stars_are_found_across_continued_lines() {
        let sh = "path_owner() {\n  case \"$1\" in\n    a/*|b) echo a ;;\n    c|\\\n    d/*.md) echo c ;;\n    *) return 1 ;;\n  esac\n}\nother() {\n  case x in e/*) ;; esac\n}\n";
        assert_eq!(star_patterns(sh), ["a/*", "d/*.md"]);
        assert_eq!(nested_path("d/*.md"), "d/fg-parity/deep/x.md");
    }
}
