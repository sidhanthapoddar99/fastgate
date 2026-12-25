use super::*;

#[test]
fn a_winning_keep_rule_silences_only_the_hint_for_the_opened_file() {
    let stamped = Stamped {
        first: "dist/build/output.json".into(),
        count: 1,
        ..Default::default()
    };
    let files = [(
        ".fastignore".to_owned(),
        "!/dist/build/output.json\n".to_owned(),
    )];
    let rules = FastIgnore::parse(files.into()).unwrap();
    let text = stamped_text("t", &stamped, &rules, &Redactor::default());
    assert!(text.contains("`dist/build/output.json`"), "{text}");
    assert!(!text.contains(".fastignore"), "{text}");
}

#[test]
fn a_file_of_a_recipe_gets_the_line_that_names_the_recipe() {
    let stamped = Stamped {
        first: "gen/types.ts".into(),
        recipe: Some("types".into()),
        count: 1,
        ..Default::default()
    };
    let rules = FastIgnore::parse(Default::default()).unwrap();
    let text = stamped_text("web.unit", &stamped, &rules, &Redactor::default());
    assert!(
        text.contains("add `recipes: [types]` to `web.unit`"),
        "{text}"
    );
    assert!(!text.contains(".fastignore"), "{text}");
}

#[test]
fn a_private_file_seen_after_a_public_one_is_only_counted() {
    let stamped = Stamped {
        first: "dist/public".into(),
        count: 1,
        private: vec!["dist/.env.private-later".into()],
        ..Default::default()
    };
    let rules = FastIgnore::parse(Default::default()).unwrap();
    let text = stamped_text("t", &stamped, &rules, &Redactor::default());
    assert!(text.contains("dist/public") && text.contains("protected"));
    assert!(!text.contains("private-later"));
}
