//! What a tool checks below its root: the globs of the boundaries, seen from there. Later entries
//! win over earlier ones, as in the config, so a `!` entry takes files back.

use crate::config::form::facts::{Base, Facts, Globs};
use crate::config::form::keys::words::{Text, Texts};
use crate::config::form::lower::lane::Lane;
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::init::tree::within;
use crate::select::braces::alternatives;
use globset::Glob;

/// The whole folder.
const ALL: &str = ".";

/// The endings of the files that a tool checks, or `None` for one that takes any file.
fn endings(runner: Runner) -> Option<&'static [&'static str]> {
    const PYTHON: &[&str] = &["py", "pyi"];
    match runner {
        Runner::Ruff => Some(&["py", "pyi", "ipynb"]),
        Runner::Mypy | Runner::Ty => Some(PYTHON),
        Runner::Oxlint => Some(&[
            "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "vue", "svelte", "astro",
        ]),
        Runner::Tsc | Runner::BunCheck => {
            Some(&["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"])
        }
        Runner::Rustfmt => Some(&["rs"]),
        _ => None,
    }
}

/// Whether the tool reads which files it checks from a project file.
pub(crate) const fn reads_project(runner: Runner) -> bool {
    crate::config::form::facts::project_name(runner).is_some()
}

/// The entries for the code of `lane` below `root`, without the files of `except`. Empty when it
/// has no file there for the tool.
pub(crate) fn of(
    facts: &Facts<'_>,
    lane: &Lane<'_>,
    (root, runner): (&str, Runner),
    except: &[Text],
) -> Texts {
    let endings = endings(runner);
    let left_out = excluded(except);
    let checked = |path: &str| {
        let ending = path.rsplit_once('.').map(|(_, ending)| ending);
        endings.is_none_or(|known| ending.is_some_and(|ending| known.contains(&ending)))
            && within(path, root)
            && lane.globs.holds(path)
            && !left_out.holds(path)
    };
    let mut entries = Vec::new();
    for at in &lane.boundary().paths {
        if at.value.starts_with('!') {
            entries.extend(taken_back(&at.value[1..], at, root));
            continue;
        }
        let own = Globs::new(std::iter::once(at.value.as_str()));
        let Some(Base { path: base, depth }) = own.bases.first() else {
            continue;
        };
        let folder = if within(root, base) { root } else { base };
        if facts.any_file_of((folder, *depth), &|path| checked(path) && own.holds(path)) {
            entries.extend(
                below(&at.value, root)
                    .into_iter()
                    .map(|glob| placed(at, glob)),
            );
        }
    }
    if entries.iter().all(|at| at.value.starts_with('!')) {
        return Vec::new();
    }
    entries.extend(except.iter().flat_map(|at| taken_back(&at.value, at, root)));
    // A folder and all that lies below it are one word for a tool.
    entries.dedup_by(|a, b| a.value == b.value);
    entries
}

pub(crate) fn excluded(except: &[Text]) -> Globs {
    let globs: Vec<String> = except
        .iter()
        .flat_map(|at| {
            let raw = at.value.trim_end_matches('/');
            if raw.is_empty() || raw.starts_with('!') || raw.ends_with("/**") {
                vec![raw.to_owned()]
            } else {
                vec![raw.to_owned(), format!("{raw}/**")]
            }
        })
        .collect();
    Globs::new(globs.iter().map(String::as_str))
}

/// No paths already means the whole root. Only a subtraction needs an explicit starting point.
pub(super) fn whole_except(root: &Text, except: &[Text]) -> Texts {
    let mut entries = Vec::new();
    for at in except {
        for back in taken_back(&at.value, at, &root.value) {
            if entries.is_empty() {
                entries.push(placed(root, ALL.to_owned()));
            }
            if !entries.iter().any(|entry| entry.value == back.value) {
                entries.push(back);
            }
        }
    }
    entries
}

fn taken_back(glob: &str, at: &Text, root: &str) -> Texts {
    let globs = below(glob, root).into_iter();
    globs.map(|glob| placed(at, format!("!{glob}"))).collect()
}

/// Whether one list behind the other means something else than each of them alone, because one
/// takes back what the other can have.
pub(crate) fn clash(a: &[Text], b: &[Text]) -> bool {
    let plain = |list: &[Text]| {
        let plain = list.iter().map(|at| at.value.as_str());
        Globs::new(plain.filter(|glob| !glob.starts_with('!'))).bases
    };
    let back = |list: &[Text]| {
        let back = list.iter().filter_map(|at| at.value.strip_prefix('!'));
        Globs::new(back).bases
    };
    let meet = |back: Vec<Base>, plain: Vec<Base>| {
        let near = |a: &Base, b: &Base| within(&a.path, &b.path) || within(&b.path, &a.path);
        back.iter().any(|a| plain.iter().any(|b| near(a, b)))
    };
    meet(back(a), plain(b)) || meet(back(b), plain(a))
}

/// The shortest list that says the same. Nothing at all stands for the whole folder.
pub(crate) fn shortest(entries: &[Text]) -> Texts {
    let takes_back = entries.iter().any(|at| at.value.starts_with('!'));
    if !takes_back && entries.iter().any(|at| at.value == ALL) {
        return Vec::new();
    }
    let mut kept: Texts = Vec::new();
    for at in entries {
        let known = !takes_back && kept.iter().any(|held| held.value == at.value);
        if !known {
            kept.push(at.clone());
        }
    }
    kept
}

/// The globs that say the same as `glob` for the files below `root`, seen from there.
fn below(glob: &str, root: &str) -> Vec<String> {
    let inner = |glob: &str| {
        glob.split('{').skip(1).any(|part| {
            part.split('}')
                .next()
                .is_some_and(|names| names.contains('/'))
        })
    };
    let whole = match inner(glob) {
        true => alternatives(glob).unwrap_or_default(),
        false => vec![glob.to_owned()],
    };
    let roots: Vec<&str> = root.split('/').filter(|part| !part.is_empty()).collect();
    let mut found = Vec::new();
    for glob in &whole {
        let parts: Vec<&str> = glob.split('/').collect();
        rebased(&parts, &roots, &mut found);
    }
    found.dedup();
    found
}

fn rebased(glob: &[&str], root: &[&str], found: &mut Vec<String>) {
    let Some((folder, deeper)) = root.split_first() else {
        // A folder is a plainer word for all that it holds.
        let glob = match glob {
            [] => return,
            ["**"] => ALL.to_owned(),
            [folder @ .., "**"] => folder.join("/"),
            whole => whole.join("/"),
        };
        if !found.contains(&glob) {
            found.push(glob);
        }
        return;
    };
    match glob.split_first() {
        Some((&"**", rest)) => {
            rebased(glob, deeper, found);
            if !rest.is_empty() {
                rebased(rest, root, found);
            }
        }
        Some((part, rest)) if matches(part, folder) => rebased(rest, deeper, found),
        _ => {}
    }
}

fn matches(part: &str, name: &str) -> bool {
    part == name || Glob::new(part).is_ok_and(|glob| glob.compile_matcher().is_match(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::de::Sourced;

    #[test]
    fn a_glob_is_seen_from_the_folder_where_the_tool_starts() {
        for (glob, root, seen) in [
            ("apps/web/**", "apps/web", vec!["."]),
            ("apps/**", "apps/web", vec!["."]),
            ("**", "", vec!["."]),
            ("apps/web/src/**", "apps/web", vec!["src"]),
            ("apps/web/*.ts", "apps/web", vec!["*.ts"]),
            ("apps/*/gen/**", "apps/web", vec!["gen"]),
            ("**/gen/**", "apps/web", vec!["**/gen"]),
            ("**/web/gen/**", "apps/web", vec!["**/web/gen", "gen"]),
            ("apps/{web/src,api}/**", "apps/web", vec!["src"]),
            ("apps/api/**", "apps/web", vec![]),
        ] {
            let mut found = below(glob, root);
            found.sort_unstable();
            assert_eq!(found, seen, "{glob} from {root}");
        }
    }

    #[test]
    fn two_lists_join_only_where_neither_takes_from_the_other() {
        let list = |globs: &[&str]| -> Texts {
            let texts = globs.iter().map(|glob| (*glob).to_owned());
            texts.map(Sourced::default_value).collect()
        };
        for (a, b, apart) in [
            (&["a", "!a/gen"][..], &["b"][..], false),
            (&["a", "!a/gen"], &["a/gen"], true),
            (&["a"], &["a/gen"], false),
            (&["a", "!**/gen"], &["b"], true),
        ] {
            assert_eq!(clash(&list(a), &list(b)), apart, "{a:?} and {b:?}");
            assert_eq!(clash(&list(b), &list(a)), apart, "{b:?} and {a:?}");
        }
    }
}
