//! The project's rule files load together, independently of other settings.

use crate::config::form::Project;
use fastgate_workspace::config::InspectLevel;
use fastgate_workspace::config::build::inspect::{Contents, Part, RuleKind};

const API: (&str, &str) = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");
const LAYOUT: &str = ".fastgate/rules/layout.yaml";
const DATA: &str = ".fastgate/rules/data.yaml";
const FOLDER: &str = "layout: { why: keep it tidy, folder: src/, holds-never: [tmp/] }";

#[test]
fn every_rule_loads_with_its_own_level_and_captures() {
    let data = "guide:
  why: each item needs a guide
  level: fail
  for-each: { file: 'catalog/<group>/*.json', value: item.id, reads: '<item>' }
  needs: [docs/<group>/<item>.md, ./<item>.json]
  instead: write the missing guide
  except: [{ path: docs/<group>/draft.md, reason: unpublished }]";
    let loaded = Project::new(&[API, (LAYOUT, FOLDER), (DATA, data)]).loaded();
    let rules = &loaded.config.project_rules;
    let layout = &rules["layout"];
    assert_eq!(layout.level, InspectLevel::Hint);
    let RuleKind::Folder {
        contents: Contents::Never(paths),
        ..
    } = &layout.kind
    else {
        panic!("expected a folder rule");
    };
    assert_eq!(paths[0], [Part::Text("tmp/".into())]);
    let guide = &rules["guide"];
    assert_eq!(guide.level, InspectLevel::Fail);
    assert_eq!(guide.instead.as_deref(), Some("write the missing guide"));
    assert_eq!(guide.except[0].reason, "unpublished");
    assert_eq!(guide.except[0].path[1], Part::Capture("group".into()));
    let RuleKind::ForEach { needs, value, .. } = &guide.kind else {
        panic!("expected required paths");
    };
    assert_eq!(value, &["item", "id"]);
    assert_eq!(needs[0][1], Part::Capture("group".into()));
    assert_eq!(needs[0][3], Part::Capture("item".into()));
    assert_eq!(needs[1][0], Part::Text("./".into()));
    assert_eq!(needs[1][1], Part::Capture("item".into()));
}

#[test]
fn each_file_can_require_a_neighbour_without_reading_a_value() {
    let data = "limits:
  why: each package sets its own limits
  for-each: { file: 'apps/**/Cargo.toml' }
  needs: [./clippy.toml]
  except: [{ path: 'apps/**/vendor/**', reason: external packages }]";
    let loaded = Project::new(&[API, (DATA, data)]).loaded();
    let limits = &loaded.config.project_rules["limits"];
    let RuleKind::ForEach {
        file,
        value,
        reads,
        needs,
    } = &limits.kind
    else {
        panic!("expected a file rule");
    };
    assert_eq!(file, &[Part::Text("apps/**/Cargo.toml".into())]);
    assert!(value.is_empty() && reads.is_empty());
    assert_eq!(needs[0], [Part::Text("./clippy.toml".into())]);
    assert_eq!(
        limits.except[0].path,
        [Part::Text("apps/**/vendor/**".into())]
    );
}

#[test]
fn a_fault_points_to_its_file_and_line_and_names_the_repair() {
    for (body, line, hint) in [
        ("  folder: src/\n  holds-only: [a]", 1, "why"),
        (
            "  why: ' '\n  folder: src/\n  holds-only: [a]",
            2,
            "nonempty",
        ),
        (
            "  why: x\n  folder: src/\n  hold-only: [a]",
            4,
            "did you mean `holds-only`",
        ),
        (
            "  why: x\n  folder: src/\n  holds-never: [<item>]",
            4,
            "bind `<item>`",
        ),
        (
            "  why: x\n  folder: src/\n  holds-only: [<bad]",
            4,
            "capture",
        ),
        (
            "  why: x\n  folder: src/\n  holds-only: [a]\n  level: off",
            5,
            "hint",
        ),
        (
            "  why: x\n  folder: src/\n  holds-only: [a]\n  except: [{path: src/a}]",
            5,
            "reason",
        ),
        (
            "  why: x\n  folder: src/\n  holds-only: [a]\n  except: [{reason: x}]",
            5,
            "path",
        ),
        (
            "  why: x\n  folder: src/\n  holds-only: [a]\n  except: [{path: src/a, reason: ' '}]",
            5,
            "nonempty",
        ),
        (
            "  why: x\n  for-each: {file: a.json, value: id}\n  needs: [b]",
            3,
            "`value` and `reads` together",
        ),
        (
            "  why: x\n  for-each: {file: a.json, reads: '<id>'}\n  needs: [b]",
            3,
            "`value` and `reads` together",
        ),
        (
            "  why: x\n  for-each: {file: a.json}\n  needs: [../b]",
            4,
            "cannot use `../`",
        ),
        (
            "  why: x\n  for-each: {file: a.json}\n  needs: [./<id>]",
            4,
            "bind `<id>`",
        ),
        (
            "  why: x\n  folder: ./src/\n  holds-only: [a]",
            3,
            "only in `needs`",
        ),
    ] {
        let project = Project::new(&[API, (DATA, &format!("rule:\n{body}"))]);
        let faults = project.faults();
        let place = format!("{DATA}:{line}:");
        assert!(
            faults
                .iter()
                .any(|f| f.starts_with(&place) && f.contains(hint)),
            "{faults:?}"
        );
    }
}

#[test]
fn unsupported_rules_name_a_working_alternative_at_the_check() {
    for (kind, target) in [("never-says", "[secret]"), ("never-uses", "storage/**")] {
        let text = format!("layer:\n  why: isolation\n  files: api/**\n  {kind}: {target}");
        let faults = Project::new(&[API, (DATA, &text)]).faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].starts_with(&format!("{DATA}:4:")), "{faults:?}");
        assert!(faults[0].contains(&format!("can't check `{kind}` yet")));
        assert!(faults[0].contains("project script or a linter"));
    }
}

#[test]
fn duplicate_names_and_private_rules_cannot_change_a_shared_definition() {
    let project = Project::new(&[API, (DATA, FOLDER), (LAYOUT, FOLDER)]);
    let faults = project.faults();
    assert!(faults[0].starts_with(&format!("{LAYOUT}:1:")), "{faults:?}");
    assert!(faults[0].contains(DATA), "{faults:?}");
    let local = Project::new(&[API, (".fastgate/local/rules/own.yaml", FOLDER)]);
    assert!(local.faults()[0].contains("shared .fastgate/rules/"));
}
