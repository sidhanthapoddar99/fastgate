//! Links below the folder of a TypeScript unit: they stop nothing, and what lies behind one counts
//! where it lies or leaves no pass.

use super::outside::never_kept;
use super::{Project, TSC};
use crate::common::commit;
use fastgate_base::fs::link::symlink;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// A folder outside the checkout with the source `b.ts`.
fn outside() -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap();
    fs::write(path.join("b.ts"), "export {}\n").unwrap();
    (folder, path)
}

impl Project {
    /// Makes the link `web/<name>` lead to `to`.
    fn link(&self, name: &str, to: impl AsRef<Path>) {
        let link = self.root().join("web").join(name);
        let _ = fs::remove_file(&link);
        symlink(to.as_ref(), &link).unwrap();
    }

    /// The tool names `file`, a path seen from `web`, as one more that it read.
    fn reads(&self, file: &str) {
        let root = self.root().canonicalize().unwrap();
        let path = match file.strip_prefix("../") {
            Some(file) => root.join(file),
            None => root.join("web").join(file),
        };
        self.write(".git/read", &format!("{}\n", path.display()));
    }

    /// The files of the findings when the tool finds an error in `web/<file>`.
    #[track_caller]
    fn faults(&self, file: &str) -> Vec<Value> {
        self.write("web/tsc", &TSC.replace("'a.ts(", &format!("'{file}(")));
        self.write(".git/fail", "");
        let (doc, exit) = self.check("ts");
        fs::remove_file(self.root().join(".git/fail")).unwrap();
        self.write("web/tsc", TSC);
        assert_eq!(exit, 1, "{doc}");
        let found = doc["targets"][0]["findings"].as_array().expect("findings");
        found.iter().map(|found| found["file"].clone()).collect()
    }
}

#[test]
fn a_file_behind_a_link_counts_where_it_lies_in_the_checkout() {
    let project = Project::new();
    for folder in ["web/one", "web/two", "shared"] {
        project.write(&format!("{folder}/b.ts"), "export {}\n");
    }
    for (to, real) in [("one", "web/one/b.ts"), ("../shared", "shared/b.ts")] {
        project.link("link", to);
        project.settled("ts", "a link that the tool reads nothing through");
        project.reads("link/b.ts");
        project.write("web/a.ts", &format!("// {to}\n"));
        project.settled("ts", to);
        project.write(real, &format!("// {to}\n"));
        project.settled("ts", "the file behind the link");
        assert_eq!(project.faults("link/b.ts"), [real]);
        fs::remove_file(project.root().join(".git/read")).unwrap();
        project.write("web/a.ts", &format!("// after {to}\n"));
    }
    let root = project.root().canonicalize().unwrap();
    let names = ["web/link/b.ts", "shared/b.ts"].map(|name| root.join(name).display().to_string());
    project.write(".git/read", &names.join("\n"));
    project.settled("ts", "one file with two names");
    project.link("b.ts", "one/b.ts");
    project.reads("b.ts");
    project.write("web/a.ts", "// a file\n");
    project.settled("ts", "a link to a file");
    project.link("b.ts", "two/b.ts");
    project.settled("ts", "the link leads to another file");
}

#[test]
fn an_ignored_folder_behind_a_link_counts_whatever_excludes_it() {
    let project = Project::new();
    project.exclude_generated();
    project.write("out/gen/b.d.ts", "export {}\n");
    project.link("link", "../out/gen");
    project.reads("link/b.d.ts");
    project.settled("ts", "the first check");
    project.write("out/gen/b.d.ts", "// two\n");
    project.settled("ts", "the file behind the link");
}

#[test]
fn a_link_to_a_missing_place_counts_by_its_text() {
    let project = Project::new();
    let (_folder, outside) = outside();
    project.link("link", "nowhere");
    project.settled("ts", "a link to nothing");
    project.link("link", outside.join("later"));
    project.settled("ts", "another text");
    fs::write(outside.join("later"), "one").unwrap();
    project.settled("ts", "a file is there now");
}

#[test]
fn a_file_behind_a_link_that_leaves_the_checkout_leaves_no_pass() {
    let project = Project::new();
    let (_folder, outside) = outside();
    project.link("link", &outside);
    project.reads("link/b.ts");
    never_kept(&project, "ts", "is a link to a folder outside the checkout");
    assert_eq!(project.faults("link/b.ts"), ["web/link/b.ts"]);
    project.write(".git/info/exclude", "web/link\n.cache/\n");
    project.settled("ts", "what lies behind an ignored link counts");
    fs::write(outside.join("b.ts"), "// two\n").unwrap();
    project.settled("ts", "the file outside");
    // Nobody looks into a cache, so only what the tool read tells.
    project.write(".cache/one", "");
    project.link("../.cache/gen", &outside);
    project.write("web/a.ts", "// a cache\n");
    project.reads("../.cache/gen/b.ts");
    never_kept(&project, "ts", "the tool read `.cache/gen/b.ts`");
}

#[test]
fn a_link_the_key_holds_keeps_the_pass_and_one_it_does_not_hold_leaves_none() {
    let project = Project::new();
    project.write("web/one/b.ts", "export {}\n");
    project.write("web/two/b.ts", "export const one = 1;\n");
    project.write("shared/c.ts", "export {}\n");
    project.write(".git/info/exclude", "shared/gen\n");
    project.link("../shared/gen", "../web/one");
    project.reads("../shared/gen/b.ts");
    // The key holds the ignored link by its text, and the file it leads to where it lies.
    project.settled("ts", "an ignored link and the file behind it");
    project.write("web/one/b.ts", "export const one = 1;\n");
    project.settled("ts", "the file behind the link");
    // The same content behind another folder: only the link's text tells.
    project.link("../shared/gen", "../web/two");
    project.settled("ts", "the link leads elsewhere");
    project.exclude_generated();
    never_kept(&project, "ts", "the tool read `shared/gen`");
    // Here the key holds the link, and at first the file that it leads to.
    project.write(".git/info/exclude", "shared/gen\n.cache/\n");
    project.write("shared/d.d.ts", "export {}\n");
    project.write("shared/.cache/d.d.ts", "export {}\n");
    project.link("link", "../shared");
    project.reads("link/d.d.ts");
    project.settled("ts", "a file that counts");
    project.reads("link/.cache/d.d.ts");
    project.write("web/a.ts", "// a cache\n");
    never_kept(&project, "ts", "the tool read `shared/.cache/d.d.ts`");
}

/// The tool reads its rules through a link, and an edit goes to the file behind it. It is green on a
/// file without the word `bad`, so a pass that answers for one with it is wrong. A config that fastgate
/// itself resolves for a tool cannot be a link at all.
#[test]
fn rules_that_a_link_leads_to_count_as_the_tool_found_them() {
    let (_folder, outside) = outside();
    let outside = outside.join("rules.json").display().to_string();
    for (link, file) in [
        ("../shared/rules.json", "shared/rules.json"),
        ("../out/rules.json", "out/rules.json"),
        ("../again", "shared/rules.json"),
        (&outside, &outside),
    ] {
        let project = Project::new();
        let file = project.root().join(file);
        let write = |text: &str| fs::write(&file, text).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write("{}\n");
        symlink("shared/rules.json".as_ref(), &project.root().join("again")).unwrap();
        project.link("rules.json", link);
        let reads = "if grep -q bad rules.json";
        project.write("web/tsc", &TSC.replace("if [ -e ../.git/fail ]", reads));
        commit(project.root(), "a config behind a link");
        project.write("web/a.ts", "export const a = 2\n");
        let red = |why: &str| {
            let before = project.checks("ts");
            let (doc, exit) = project.check("ts");
            let started = project.checks("ts") - before;
            assert_eq!((exit, started), (1, 1), "{link}, {why}: {doc}");
        };
        project.fresh("ts", "the first check");
        write("{\"bad\": 1}\n");
        red("an edit");
        write("{}\n// two\n");
        project.fresh("ts", "the next edit");

        let shown = file.display();
        // The tool looks at its config after this.
        let good = format!("echo '{{}}' > '{shown}'\n");
        let bad = "{\"bad\": 2}\n";
        for (what, begins, during, ends) in [
            ("an edit during the check", "{}\n// three\n", "", bad),
            ("a file put back during the check", bad, &good[..], bad),
        ] {
            write(begins);
            let tool = TSC.replace("if [ -e ../.git/fail ]", reads);
            let back =
                format!("fi\n[ ! -e ../.git/after ] || cp ../.git/after '{shown}'\nfiles\n\"");
            assert!(tool.contains("fi\nfiles\n"));
            project.write(
                "web/tsc",
                &tool.replace("fi\nfiles\n", back.trim_end_matches('"')),
            );
            project.write(".git/during", during);
            project.write(".git/after", ends);
            let (doc, exit) = project.check("ts");
            assert!([0, 3].contains(&exit), "{link}, {what}: {doc}");
            for file in ["during", "after"] {
                fs::remove_file(project.root().join(".git").join(file)).unwrap();
            }
            red(what);
        }
    }
}
