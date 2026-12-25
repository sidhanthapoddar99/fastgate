//! Tests that the old config never ran. The boundary keeps that with `test: false`, and a note
//! names one of the files, because nobody may know of the hole.

use crate::config::form::facts::Facts;
use crate::config::form::yaml::{Map, Yaml, document};
use crate::config::form::{lower, typed};
use crate::config::migrate::form::draft::{Draft, Page};
use crate::config::migrate::form::groups::BOUNDARY;
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::Plan;
use crate::config::tree::yaml_doc;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>) {
    let old = draft.old;
    let facts = Facts::new(&old.root);
    let untested = untested(draft, &facts);
    for boundary in &plan.boundaries {
        let Some(language) = boundary.language.filter(|_| !boundary.has_tests()) else {
            continue;
        };
        let paths = &old.paths;
        let mut mine = boundary.files.among(paths).iter();
        // Also tests that run elsewhere would run here again. Without any, a first one is a new
        // group, so nobody misses it.
        if boundary.members.is_empty() && !mine.any(|at| facts.shows_test(language, &paths[*at])) {
            continue;
        }
        let file = untested.get(&boundary.name);
        if let Some(Page {
            body: Yaml::Map(body),
            ..
        }) = draft.pages.get_mut(&boundary.path())
        {
            body.put("test", false);
            body.sort(&BOUNDARY);
        }
        if let Some(file) = file {
            let text = format!(
                "the old config ran no tests of this boundary, and files such as `{file}` may hold \
                 some. `test: false` in `{}` says so; take that line out to run them",
                boundary.path()
            );
            draft.note(NoteKind::ByHand, &boundary.def.source, text);
        }
    }
}

/// Each boundary that has tests which nothing runs, with one of the files.
fn untested(draft: &Draft<'_>, facts: &Facts<'_>) -> BTreeMap<String, String> {
    let text = document(&[], &Yaml::Map(whole(draft)));
    // A fault in these files stops this, and the loader names it when it reads them.
    let Ok(merged) = yaml_doc::parse(&text, Path::new("fastgate.yaml")) else {
        return BTreeMap::new();
    };
    let Ok(form) = typed::whole(&merged) else {
        return BTreeMap::new();
    };
    lower::untested(&form, &merged, facts)
}

/// All new files as one.
fn whole(draft: &Draft<'_>) -> Map {
    let mut whole = Map::default();
    for (path, page) in &draft.pages {
        let Yaml::Map(body) = &page.body else {
            continue;
        };
        let path = path
            .trim_start_matches(".fastgate/")
            .trim_end_matches(".yaml");
        let mut body = body.clone();
        match path.split_once('/') {
            None => whole.fields.append(&mut body.fields),
            Some((shelf, name)) => {
                if whole.get(shelf).is_none() {
                    whole.put(shelf, Map::open());
                }
                if let Some(shelf) = whole.map_mut(shelf) {
                    shelf.put(name, body);
                }
            }
        }
    }
    whole
}
