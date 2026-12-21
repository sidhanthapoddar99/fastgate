use super::{changed, images};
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
    for answer in [Err("`docker` did not finish in time"), Ok(""), Ok("a\n")] {
        let why = asked(&["db", "api"], &[], answer).expect_err("nothing to rest on");
        assert!(
            why.starts_with("the target runs, because the images"),
            "{why}"
        );
    }
}

#[test]
fn an_image_that_changed_is_named() {
    let of = |id| asked(&["db:1", "api"], &[], Ok(id)).expect("facts");
    let before = of("1\n2\n");
    assert_eq!(changed(&before, &of("1\n2\n")), None);
    assert_eq!(changed(&before, &of("1\n3\n")), Some("api"));
    let mut other = before.clone();
    other.push(("rustc".into(), "x".into()));
    assert_eq!(changed(&other, &before), None);
}

#[test]
fn an_image_a_step_reaches_that_changed_is_named() {
    let of = |id| {
        let facts = asked(&["db:1"], &[], Ok(id)).expect("facts");
        let step = |(key, value)| (format!("step.s: {key}"), value);
        facts.into_iter().map(step).collect::<Vec<_>>()
    };
    assert_eq!(changed(&of("1\n"), &of("2\n")), Some("db:1"));
    let other = vec![("step.s: python".to_owned(), "1".to_owned())];
    assert_eq!(changed(&other, &[]), None);
}
