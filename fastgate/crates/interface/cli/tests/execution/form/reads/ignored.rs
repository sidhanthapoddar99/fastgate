//! Files that Git ignores: they count by content for the group that names them in `reads`, and a cache
//! counts for nothing.

use super::{
    READS, READS_DATA, fails_with, kept, names_every_read, project_with, ran, reads_ok, whole,
};

#[test]
fn an_ignored_file_counts_by_content_whether_a_glob_or_its_full_name_names_it() {
    // Git ignores two whole folders, and a file beside a tracked one.
    let ignored = [
        "fixtures/gen.json",
        "data/local.json",
        "generated/schema.json",
    ];
    let private = "fixtures/.env.fixture";
    let group =
        format!("programs: [lib], reads: [data/**, fixtures/**, generated/schema.json, {private}]");
    let project = project_with(&whole(&group), |project| {
        project.append(".gitignore", "/fixtures/\n/data/local.json\n/generated/\n");
        for path in ignored {
            project.write(path, "ok\n");
        }
        project.write(private, "one\n");
        let body = ignored.map(reads_ok).join("\n    ");
        project.package("a", "", &format!("{READS_DATA}\n    {body}"));
    });
    names_every_read(&ran(&project));
    kept(&project);
    for path in ignored {
        project.write(path, &format!("bad {path}\n"));
        fails_with(&project, &format!("left: \"bad {path}\""));
        project.write(path, "ok\n");
    }
    // fastgate never opens a credential file, and no test here reads this one: it counts by its size
    // and time.
    kept(&project);
    project.write(private, "one more\n");
    ran(&project);
}

#[test]
fn a_cache_folder_counts_for_nothing() {
    let project = project_with(&whole(READS), |project| {
        project.append(".gitignore", "/crates/a/gen/\n");
        project.write("crates/a/gen/.cache/state.bin", "one\n");
    });
    ran(&project);
    kept(&project);
    project.write("crates/a/gen/.cache/state.bin", "two\n");
    kept(&project);
}
