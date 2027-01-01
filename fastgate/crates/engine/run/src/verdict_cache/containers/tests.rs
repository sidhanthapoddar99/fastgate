use super::super::tools::NO_ANSWER;
use super::images;
use crate::language::ToolQuery;
use fastgate_cache::ordinary::facts::changed;
use std::collections::BTreeSet;
use std::path::Path;

type Facts = Result<Vec<(String, String)>, String>;

fn asked(names: &[&str], engines: &[&'static str], answer: Result<&str, &str>) -> Facts {
    let engines: BTreeSet<_> = engines.iter().copied().collect();
    let found = images(names, &engines, Path::new("/x"), &|query| {
        assert_eq!(query.args[..4], ["image", "inspect", "--format", "{{.Id}}"]);
        assert_eq!(query.args[4..], *names);
        let answer = answer.map(|ids| ids.replace('@', &query.program));
        answer.map_err(str::to_owned)
    });
    found.map_err(|why| why.0)
}

#[test]
fn each_image_is_one_fact_for_each_engine() {
    let fact = |key: &str, id: &str| (key.to_owned(), id.to_owned());
    assert_eq!(asked(&[], &["docker"], Err("never asked")), Ok(vec![]));
    assert_eq!(
        asked(&["db:1", "api"], &[], Ok("sha256:1\nsha256:2\n")),
        Ok(vec![
            fact("image of docker: db:1", "sha256:1"),
            fact("image of docker: api", "sha256:2"),
            fact("fresh runner results", "1"),
        ])
    );
    assert_eq!(
        asked(&["db"], &["podman", "docker"], Ok("id-@\n")),
        Ok(vec![
            fact("image of docker: db", "id-docker"),
            fact("image of podman: db", "id-podman"),
            fact("fresh runner results", "1"),
        ])
    );
}

#[test]
fn an_engine_that_does_not_name_every_image_proves_no_pass() {
    let late = (
        Err("`docker` did not finish in time"),
        "did not answer in time: `docker` did",
    );
    let silent = "gave no ID for each image";
    for (answer, said) in [late, (Ok(""), silent), (Ok("a\n"), silent)] {
        let why = asked(&["db", "api"], &[], answer).expect_err("nothing to rest on");
        let start = format!("the target runs, because `docker` {said}");
        assert!(why.starts_with(&start), "{why}");
    }
}

/// What the note says of `names` where the engine holds `held` alone, and lists what it holds only
/// while it `works`.
fn lacking(names: &[&str], held: &[&str], works: bool) -> String {
    let ask = |query: &ToolQuery| {
        let fine = match query.args[1].as_str() {
            "inspect" => query.args[4..].iter().all(|name| held.contains(&&name[..])),
            _ => works,
        };
        let words = query.args.join(" ");
        fine.then(|| "id\n".repeat(names.len()))
            .ok_or_else(|| format!("`{} {words}` {NO_ANSWER}", query.program))
    };
    let engines = BTreeSet::from(["podman"]);
    let found = images(names, &engines, Path::new("/x"), &ask);
    found.expect_err("nothing to rest on").0
}

#[test]
fn an_image_that_is_not_there_is_named_and_an_engine_that_does_not_work_says_nothing_of_one() {
    let one = lacking(&["api", "db:1"], &["api"], true);
    let start = "the target runs, because the image `db:1` is not on this computer. ";
    assert!(one.starts_with(start), "{one}");
    assert!(one.contains("with `podman`"), "{one}");
    let both = lacking(&["api", "db:1"], &[], true);
    assert!(
        both.contains("because the images `api`, `db:1` are not"),
        "{both}"
    );
    let down = lacking(&["api", "db:1"], &[], false);
    let start = "the target runs, because `podman` did not answer: `podman image inspect ";
    assert!(down.starts_with(start), "{down}");
}

#[test]
fn an_image_that_changed_is_named() {
    let of = |id| asked(&["db:1", "api"], &[], Ok(id)).expect("facts");
    let before = of("1\n2\n");
    assert_eq!(changed(&before, &of("1\n3\n")), "the image `api`");
}
