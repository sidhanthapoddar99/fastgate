//! A link counts by where it leads, and the files behind it count for the tests that reach it,
//! whatever their boundary leaves out and whatever the link is called.

use super::{
    READS, READS_DATA, boundary, breaks_a, fails_with, kept, project_with, ran, reads_ok, whole,
};

#[test]
fn a_tracked_link_counts_the_contents_of_the_folder_behind_it() {
    let project = project_with(&whole(READS), |project| {
        project.append(".gitignore", "/shared_data/\n");
        project.write("shared_data/gen.txt", "ok\n");
        project.link("crates/a/shared", "../../shared_data");
        let read = reads_ok("crates/a/shared/gen.txt");
        project.package("a", "", &format!("{READS_DATA}\n    {read}"));
    });
    ran(&project);
    kept(&project);
    project.write("shared_data/gen.txt", "bad\n");
    breaks_a(&project);
    // The folder behind the link is covered, so its old content brings the pass back.
    project.write("shared_data/gen.txt", "ok\n");
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
}

/// The boundary leaves the folders behind the links out, so only the links bring their files in: one
/// that Git tracks, and four that Git ignores, by name or with the folder that they lie in, two of
/// them named like a cache and one like a log.
#[test]
fn a_link_into_another_boundary_counts_what_it_leads_to_whatever_its_name() {
    // Each link leads to a folder of its own, so no other link counts its file.
    let links = [
        ("shared", "seeds/tracked"),
        (".cache", "seeds/cache"),
        ("gen/shared", "seeds/gen"),
        ("gen/in.log", "seeds/gen_log"),
        ("gen/.cache", "seeds/gen_cache"),
    ];
    let code = boundary("[crates/**, data/**, Cargo.toml, Cargo.lock]", READS);
    let project = project_with(&code, |project| {
        project.write(".fastgate/boundaries/seeds.yaml", "paths: [seeds/**]\n");
        project.append(".gitignore", "/crates/a/gen/\n/crates/a/.cache\n");
        let mut body = READS_DATA.to_owned();
        for (at, seeds) in links {
            project.write(&format!("{seeds}/value.txt"), "ok\n");
            let up = "../".repeat(2 + at.matches('/').count());
            project.link(&format!("crates/a/{at}"), &format!("{up}{seeds}"));
            body += &reads_ok(&format!("crates/a/{at}/value.txt"));
        }
        project.package("a", "", &body);
    });
    ran(&project);
    kept(&project);
    for (at, seeds) in links {
        project.write(&format!("{seeds}/value.txt"), &format!("bad {at}\n"));
        fails_with(&project, &format!("left: \"bad {at}\""));
        project.write(&format!("{seeds}/value.txt"), "ok\n");
    }
}

/// A document counts too when a link of the package leads to its folder.
#[test]
fn an_ignored_link_inside_a_package_counts_the_documents_that_it_leads_to() {
    let project = project_with(&whole(READS), |project| {
        project.append(".gitignore", "/crates/a/linked_docs\n");
        project.write("docs/notes.md", "ok\n");
        project.link("crates/a/linked_docs", "../../docs");
        let read = reads_ok("crates/a/linked_docs/notes.md");
        project.package("a", "", &format!("{READS_DATA}\n    {read}"));
    });
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "bad\n");
    breaks_a(&project);
}

/// Neither folder changes, only where the link leads.
#[test]
fn a_link_named_like_a_cache_that_leads_elsewhere_runs_the_tests() {
    for (ignored, at, up) in [
        ("/crates/a/gen/\n", "crates/a/gen/.cache", "../../../"),
        ("/crates/a/.cache\n", "crates/a/.cache", "../../"),
    ] {
        let project = project_with(&whole(READS), |project| {
            project.append(".gitignore", ignored);
            project.write("seeds/value.txt", "ok\n");
            project.write("other/value.txt", "bad\n");
            project.link(at, &format!("{up}seeds"));
            let read = reads_ok(&format!("{at}/value.txt"));
            project.package("a", "", &format!("{READS_DATA}\n    {read}"));
        });
        ran(&project);
        kept(&project);
        project.link(at, &format!("{up}other"));
        // The failure leaves no pass behind.
        fails_with(&project, "left: \"bad\"");
        fails_with(&project, "left: \"bad\"");
    }
}

/// The test asks only whether `notes.md` is there, through a link in a folder of the package that Git
/// ignores. The files that Git lists behind the link count, a document included, and so does where the
/// link leads.
#[test]
fn a_link_in_an_ignored_folder_of_a_package_counts_what_it_leads_to() {
    for name in ["linked_docs", ".cache"] {
        let at = format!("crates/a/gen/{name}");
        let project = project_with(&whole(READS), |project| {
            project.append(".gitignore", "/crates/a/gen/\n");
            project.write("seeds/notes.md", "seed\n");
            project.link(&at, "../../../docs");
            let there = format!(
                "assert!(std::path::Path::new(&format!(\"{{root}}/{at}/notes.md\")).exists());"
            );
            project.package("a", "", &format!("{READS_DATA}\n    {there}"));
        });
        ran(&project);
        kept(&project);
        project.write("docs/notes.md", "other notes\n");
        ran(&project);
        kept(&project);
        project.link(&at, "../../../seeds");
        ran(&project);
        kept(&project);
        project.write("seeds/notes.md", "another seed\n");
        ran(&project);
        project.remove("seeds/notes.md");
        breaks_a(&project);
    }
}
