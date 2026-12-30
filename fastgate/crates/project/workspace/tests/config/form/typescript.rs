//! Which projects of TypeScript a type check looks at. `tsc -b` follows `references`, and a call for
//! a project file without files of its own would check nothing.

use super::Project;

/// The file of the common web templates: it only names others.
const ONLY: &str = "{\n  // Each has its own settings.\n  \"files\": [],\n  \"references\": [{ \"path\": \
                    \"./tsconfig.app.json\" }, { \"path\": \"./tsconfig.node.json\" }],\n}\n";
const APP: (&str, &str) = ("web/tsconfig.app.json", "{\"include\": [\"src\"]}");
const NODE: (&str, &str) = (
    "web/tsconfig.node.json",
    "{\"include\": [\"vite.config.ts\"]}",
);
const WEB: (&str, &str) = (
    ".fastgate/boundaries/web.yaml",
    "language: typescript\npaths: [web/**]\n",
);
const PACKAGE: (&str, &str) = ("web/package.json", "{}");

/// Each type check as its name, the folder that it starts in and its project file.
fn checks(files: &[(&str, &str)]) -> Vec<(String, String, String)> {
    let loaded = Project::new(files).loaded();
    let units = loaded.config.checks.iter();
    let units = units.map(|(name, check)| (name.clone(), check.unit.clone()));
    let types = units.filter(|(_, unit)| unit.tool.checks_typescript());
    types
        .map(|(name, unit)| (name, unit.root, unit.project_file.unwrap_or_default()))
        .collect()
}

fn these(expected: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    let own = |text: &str| text.to_owned();
    let expected = expected.iter();
    expected
        .map(|(name, root, file)| (own(name), own(root), own(file)))
        .collect()
}

const BOTH: &[(&str, &str, &str)] = &[
    ("web.typecheck-app", "web", "tsconfig.app.json"),
    ("web.typecheck-node", "web", "tsconfig.node.json"),
];
const WHOLE: &[(&str, &str, &str)] = &[("web.typecheck", "web", "")];

#[test]
fn only_an_implicit_type_check_needs_a_discoverable_tsconfig() {
    let package = (PACKAGE.0, r#"{"devDependencies":{"typescript":"5"}}"#);
    let nested = ("web/src/tsconfig.json", "{}");
    assert!(checks(&[WEB, package, nested]).is_empty());
    let native = (
        PACKAGE.0,
        r#"{"devDependencies":{"@typescript/native":"7"}}"#,
    );
    assert!(checks(&[WEB, native, nested]).is_empty());
    let parent = ("tsconfig.json", "{}");
    assert_eq!(checks(&[WEB, package, parent]), these(WHOLE));

    let own = format!("{}typecheck: true\n", WEB.1);
    assert_eq!(checks(&[(WEB.0, &own), package]), these(WHOLE));
    let usual = (".fastgate/languages/typescript.yaml", "typecheck: true\n");
    assert_eq!(checks(&[WEB, package, usual]), these(WHOLE));
    let tool = (usual.0, "tools: { typecheck: tsc }\n");
    assert_eq!(checks(&[WEB, package, tool]), these(WHOLE));
    let named = format!("{}typecheck: {{ project: {} }}\n", WEB.1, APP.0);
    let one = [("web.typecheck", "web", "tsconfig.app.json")];
    assert_eq!(checks(&[(WEB.0, &named), package, APP]), these(&one));
}

type Case<'a> = (
    &'a str,
    &'a [(&'a str, &'a str)],
    &'a [(&'a str, &'a str, &'a str)],
);

#[test]
fn a_project_file_that_only_refers_gives_a_check_for_each_project_behind_it() {
    let main = |text| ("web/tsconfig.json", text);
    let base = |text| ("web/base.json", text);
    let with = |more: &str| {
        format!(
            "{{{more}, \"references\": [{{\"path\": \"./tsconfig.app.json\"}}, \
             {{\"path\": \"tsconfig.node.json\"}}]}}"
        )
    };
    let include = with("\"include\": []");
    let by_base = with("\"extends\": \"./base\"");
    let all = with("\"compilerOptions\": {}");
    let beside = with("\"files\": [], \"include\": [\"src\"]");
    let of_base = with("\"files\": [], \"extends\": [\"./base.json\"]");
    let no_base = with("\"files\": [], \"extends\": \"@they/base\"");
    let cases: [Case<'_>; 10] = [
        ("files", &[main(ONLY)], BOTH),
        ("include", &[main(&include)], BOTH),
        // The folder stands for its `tsconfig.json`, and the way back ends.
        (
            "through another one",
            &[
                main("{\"files\": [], \"references\": [{\"path\": \"./all\"}]}"),
                (
                    "web/all/tsconfig.json",
                    "{\"files\": [], \"references\": [{\"path\": \"../\"}, \
                     {\"path\": \"../tsconfig.app.json\"}, {\"path\": \"../tsconfig.node.json\"}]}",
                ),
            ],
            BOTH,
        ),
        (
            "by its base",
            &[main(&by_base), base("{\"files\": []}")],
            BOTH,
        ),
        // These have files of their own.
        ("all files", &[main(&all)], WHOLE),
        ("files beside", &[main(&beside)], WHOLE),
        (
            "files of its base",
            &[main(&of_base), base("{\"include\": [\"src\"]}")],
            WHOLE,
        ),
        // Nobody knows what these say, so the tool gets them as they are.
        ("no base", &[main(&no_base)], WHOLE),
        (
            "out of here",
            &[main(
                "{\"files\": [], \"references\": [{\"path\": \"../..\"}]}",
            )],
            WHOLE,
        ),
        ("no projects", &[main("{\"files\": []}")], WHOLE),
    ];
    for (case, files, expected) in cases {
        let all = [&[WEB, PACKAGE, APP, NODE], files].concat();
        assert_eq!(checks(&all), these(expected), "{case}");
    }
}

#[test]
fn a_project_in_the_config_wins_and_starts_at_the_main_folder() {
    let files = |project: &str| {
        let web = format!("{}typecheck: {{ project: {project} }}\n", WEB.1);
        let main = ("web/tsconfig.json", ONLY);
        checks(&[(WEB.0, &web), PACKAGE, APP, NODE, main])
    };
    let one = [("web.typecheck", "web", "tsconfig.app.json")];
    assert_eq!(files("web/tsconfig.app.json"), these(&one));
    let two = "[web/tsconfig.app.json, web/tsconfig.node.json]";
    assert_eq!(files(two), these(BOTH));
    assert_eq!(files("web/tsconfig.json"), these(BOTH));

    let web = format!("{}typecheck: {{ project: tsconfig.app.json }}\n", WEB.1);
    let faults = Project::new(&[(WEB.0, &web), PACKAGE, APP]).faults();
    assert!(faults[0].contains("`web/tsconfig.app.json`"), "{faults:?}");
}

/// The main folder's file names the packages, whose boundaries have the same check already.
#[test]
fn a_project_is_checked_once_for_all_that_lead_to_it() {
    let boundary = |name: &str| format!("language: typescript\npaths: [{name}/**]\n");
    let (api, web) = (boundary("api"), boundary("web"));
    let files = [
        (".fastgate/boundaries/api.yaml", api.as_str()),
        (
            ".fastgate/boundaries/top.yaml",
            "language: typescript\npaths: [top.ts]\nroot: [., tools]\n",
        ),
        (".fastgate/boundaries/web.yaml", web.as_str()),
        ("package.json", "{}"),
        ("node_modules/.bin/tsc", ""),
        ("api/package.json", "{}"),
        ("api/tsconfig.json", "{}"),
        ("web/package.json", "{}"),
        ("web/tsconfig.json", "{}"),
        ("tools/tsconfig.build.json", "{}"),
        (
            "tsconfig.json",
            "{\"files\": [], \"references\": [{\"path\": \"api\"}, \
             {\"path\": \"web/tsconfig.json\"}, {\"path\": \"tools/tsconfig.build.json\"}]}",
        ),
    ];
    let expected = [
        ("top.typecheck-tools-build", "tools", "tsconfig.build.json"),
        ("typecheck.api", "api", ""),
        ("typecheck.web", "web", ""),
    ];
    assert_eq!(checks(&files), these(&expected));
    let loaded = Project::new(&files).loaded();
    let of = |boundary| Vec::from_iter(loaded.checks_for("typecheck", Some(boundary)));
    assert_eq!(of("api"), ["typecheck.api"]);
    assert_eq!(of("top").len(), 3);
    let unit = &loaded.config.checks["top.typecheck-tools-build"].unit;
    let program = unit.executable.as_deref();
    assert_eq!(program, Some("../node_modules/.bin/tsc"));
}
