//! `after` in a group of tests and in `custom`: what its names stand for.

use super::Project;

const CARGO: &str = "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const HEAD: &str = "language: rust\npaths: [api/**]\ntypecheck: false\ntest:\n  unit: {}\n";

fn api(more: &str) -> Project {
    Project::new(&[
        ("api/Cargo.toml", CARGO),
        ("api/src/lib.rs", ""),
        (
            ".fastgate/boundaries/docs.yaml",
            "paths: [docs/**]\ncustom:\n  links: { type: test, run: [check-links] }\n",
        ),
        (".fastgate/boundaries/api.yaml", &format!("{HEAD}{more}")),
    ])
}

#[test]
fn a_name_is_a_check_of_the_own_boundary_or_a_full_one() {
    let loaded = api("  slow: { after: [unit, docs.links, lint, docs.typecheck] }\n").loaded();
    let leaves = loaded.config.graph.leaves("api.slow").expect("a target");
    assert_eq!(
        leaves[0].after,
        ["api.unit", "docs.links"],
        "the gate lints before it tests"
    );
    let turn = ["api.slow", "docs.links", "api.unit"].map(str::to_owned);
    let turn = loaded.config.graph.in_turn(&turn);
    assert_eq!(turn, ["docs.links", "api.unit", "api.slow"]);
}

#[test]
fn an_order_that_cannot_be_kept_is_a_fault_at_its_name() {
    let line = |more: &str| HEAD.lines().count() + more.lines().count();
    for (more, at, why) in [
        (
            "  slow: { after: [unti] }\n",
            "test.slow",
            "no check is called `api.unti`; did you mean `api.unit`?",
        ),
        (
            "  slow: { after: [web.pages] }\n",
            "test.slow",
            "no check is called `web.pages`; there is: \
             api.format, api.lint, api.slow, api.unit, docs.links",
        ),
        (
            "  slow: { after: [slow] }\n",
            "test.slow",
            "these checks wait for each other: api.slow → api.slow",
        ),
        (
            "  slow: { after: [more] }\n  more: { after: [slow] }\n",
            "test.more",
            "these checks wait for each other: api.more → api.slow → api.more",
        ),
        (
            "custom:\n  names: { type: lint, run: [names], after: [unit] }\n",
            "custom.names",
            "a lint check runs before every test check, so `api.names` can't wait for `api.unit`",
        ),
        (
            "custom:\n  names: { type: lint, run: [names], after: [typecheck] }\n",
            "custom.names",
            "a lint check runs before every typecheck check, so `api.names` can't wait for \
             `api.typecheck`",
        ),
    ] {
        let faults = api(more).faults();
        let place = format!(".fastgate/boundaries/api.yaml:{}", line(more));
        assert_eq!(faults, [format!("{place}: `api.{at}.after[0]`: {why}")]);
    }
}
