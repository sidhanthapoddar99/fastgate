use super::*;

fn fixture() -> Checkout {
    let mut c = Checkout::new(
        vec!["mail".into(), "copy".into(), "plain".into()],
        |_| "note",
    );
    fs::create_dir_all(c.loaded.root.join(".fastgate/resources/team")).unwrap();
    c.write(
        ".fastgate/resources/team/inbox.yaml",
        "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []",
    );
    for name in ["mail", "copy"] {
        let file = format!(".fastgate/boundaries/{name}-src.toml");
        let text = fs::read_to_string(c.loaded.root.join(&file)).unwrap();
        c.write(&file, &format!("resources=['inbox']\n{text}"));
    }
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    c
}

fn reused(c: &Checkout, at: &str, between: impl FnOnce()) -> Vec<String> {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(at);
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all_with(&c.asked(&c.names), between)
        .reused
        .into_keys()
        .collect()
}

#[test]
fn a_command_resource_without_evidence_cannot_credit_the_consumer() {
    let c = fixture();
    c.prime(&["plain".into()]);
    assert_eq!(reused(&c, "no-proof", || {}), ["plain"]);
}
