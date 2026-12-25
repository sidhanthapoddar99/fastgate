//! The two files that are about single files and tests: `.fastignore`, which stays, takes the
//! project's old rules for paths, and `skip.toml` becomes `skip.yaml`.

use super::draft::Draft;
use super::note::NoteKind;
use super::plan::cover::Globs;
use crate::boundary::is_doc;
use crate::config::de::Sourced;
use crate::config::form::yaml::{Item, Map, Yaml};
use crate::config::keys::boundaries::Docs;
use std::collections::BTreeSet;

pub(super) const IGNORE: &str = ".fastignore";

/// The new `.fastignore`, when it changes. Its own lines stay as they are.
pub(super) fn ignore(draft: &mut Draft<'_>) {
    let old = draft.old;
    let project = &old.project;
    let mut parts: Vec<(&str, Vec<String>)> = Vec::new();
    let line = |glob: &Sourced<String>| glob.value.clone();
    let back = |glob: &Sourced<String>| format!("!{}", glob.value);
    let rules = project
        .rule
        .iter()
        .filter(|rule| rule.value.ignore.as_ref().is_some_and(|on| on.value));
    let mut never: Vec<String> = project.ignore.iter().map(line).collect();
    for rule in rules {
        never.extend(rule.value.paths.iter().map(line));
        never.extend(rule.value.except.iter().map(back));
    }
    parts.push(("Never counts", never));
    let new = project
        .selection
        .ignore_untracked
        .iter()
        .map(line)
        .collect();
    parts.push(("New files that never count", new));
    let of_boundaries = project.boundary.values().flat_map(|def| {
        let own: Vec<&str> = def
            .value
            .ignore
            .iter()
            .map(|glob| glob.value.as_str())
            .collect();
        def.value
            .include
            .iter()
            .filter(move |glob| !only_own(&glob.value, &own))
    });
    let counts: Vec<_> = project.include.iter().chain(of_boundaries).collect();
    let (of_docs, others): (Vec<_>, Vec<_>) = counts
        .into_iter()
        .partition(|glob| is_doc(&sample(&glob.value)));
    parts.push((
        "Counts, although Git ignores it",
        others.into_iter().map(back).collect(),
    ));
    let mut of_docs: Vec<String> = of_docs.into_iter().map(back).collect();
    of_docs.extend(docs(draft));
    parts.push(("These docs count, because tests read them", of_docs));
    let mut text = old
        .files
        .get(std::path::Path::new(IGNORE))
        .cloned()
        .unwrap_or_default();
    let known: Vec<String> = text.lines().map(|line| line.trim().to_owned()).collect();
    let before = text.len();
    for (title, lines) in parts {
        let mut new: Vec<String> = Vec::new();
        for line in lines {
            if !known.contains(&line) && !new.contains(&line) {
                new.push(line);
            }
        }
        let lines = new;
        if lines.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
        }
        text.push_str(&format!("# {title}\n{}\n", lines.join("\n")));
    }
    if text.len() != before {
        draft.plain.insert(IGNORE.to_owned(), text);
    }
}

/// Whether a boundary's `include` only took back what its own `ignore` left out. Then its `paths`
/// say it all. Every other one names files that Git or the rule for docs leaves out.
fn only_own(glob: &str, ignored: &[&str]) -> bool {
    let name = glob.rsplit('/').next().unwrap_or_default();
    let named = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| !extension.contains(['*', '?', '{', '[']));
    let own = Globs::new(ignored.iter().copied());
    named && !is_doc(&sample(glob)) && Globs::new([glob]).may_meet(&own)
}

/// A path that the glob names.
fn sample(glob: &str) -> String {
    glob.replace(['*', '?'], "x")
}

/// Lines that count documentation again, for the project or below the paths of one boundary.
fn docs(draft: &mut Draft<'_>) -> Vec<String> {
    let project = &draft.old.project;
    let whole = project
        .boundaries
        .docs
        .as_ref()
        .is_some_and(|docs| docs.value == Docs::Include);
    let mut lines = Vec::new();
    if whole {
        lines.extend(["!*.md", "!docs/"].map(str::to_owned));
        let others = other_docs(draft, &|path| !path.split('/').any(|part| part == "docs"));
        let others = others.into_iter().map(|line| format!("!{}", last(&line)));
        for line in others {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        draft.note_at(
            NoteKind::Changed,
            &["boundaries", "docs"],
            "stands in `.fastignore` now, as lines with `!`",
        );
        return lines;
    }
    let mut own = Vec::new();
    for (name, def) in &project.boundary {
        if def
            .value
            .docs
            .as_ref()
            .is_some_and(|docs| docs.value == Docs::Include)
        {
            own.push(name.as_str());
            lines.extend(
                def.value
                    .paths
                    .iter()
                    .filter(|glob| !glob.value.starts_with('!'))
                    .map(|glob| {
                        let folder = glob.value.trim_end_matches("**").trim_end_matches('/');
                        format!("!/{folder}/**/*.md")
                    }),
            );
            let paths = Globs::new(def.value.paths.iter().map(|glob| glob.value.as_str()));
            let others = other_docs(draft, &|path| paths.holds(path));
            lines.extend(others.into_iter().map(|line| format!("!/{line}")));
        }
    }
    for name in own {
        let text = "stands in `.fastignore` now, as lines with `!`. They hold for every boundary \
                    that owns these files";
        draft.note_at(NoteKind::Changed, &["boundary", name, "docs"], text);
    }
    lines
}

/// The documents among the files that `takes` holds and that `*.md` leaves out: a whole folder
/// `docs`, with a `/` at its end, or a file such as `LICENSE.txt`.
fn other_docs(draft: &Draft<'_>, takes: &dyn Fn(&str) -> bool) -> BTreeSet<String> {
    let there = draft.old.paths.iter().map(String::as_str);
    let there = there.filter(|path| !path.ends_with(".md") && is_doc(path) && takes(path));
    let named = there.map(|path| {
        let mut above = path.match_indices('/').map(|(at, _)| &path[..at]);
        let folder = above.find(|above| last(above).eq_ignore_ascii_case("docs"));
        folder.map_or_else(|| path.to_owned(), |folder| format!("{folder}/"))
    });
    named.collect()
}

/// The last name of a path, with the `/` at the end of a folder.
fn last(path: &str) -> &str {
    let name = path.trim_end_matches('/').rfind('/');
    name.map_or(path, |at| &path[at + 1..])
}

/// `.fastgate/skip.yaml`, with the new names of the targets.
pub(super) fn skips(draft: &mut Draft<'_>) {
    let old = draft.old;
    let mut items: Vec<Item> = Vec::new();
    for skip in &old.project.skip {
        let mut map = Map::lines();
        map.put("case", &skip.value.case);
        if let Some(target) = &skip.value.target {
            match draft.names.get(&target.value).map(Vec::as_slice) {
                Some([one]) => map.put("check", one.as_str()),
                _ => {
                    let text = format!(
                        "`{}` is no longer one check; name it in `check`",
                        target.value
                    );
                    draft.note(NoteKind::ByHand, &target.source, text);
                    map.put("check", target);
                }
            }
        }
        map.put("reason", &skip.value.reason);
        map.put("until", skip.value.until.value.to_string());
        if let Some(owner) = &skip.value.owner {
            map.put("owner", owner);
        }
        items.push(Item {
            value: Yaml::Map(map),
            comment: draft.comments.take(&skip.source).all_above(),
        });
    }
    let header = draft
        .comments
        .header(std::path::Path::new(".fastgate/skip.toml"));
    draft.page(".fastgate/skip.yaml", header, items);
}
