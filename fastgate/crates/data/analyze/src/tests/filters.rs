use super::{SHOP, reused, run};
use crate::{Filter, is_named};
use fastgate_base::starter::Starter;

#[test]
fn every_part_of_a_filter_leaves_out_what_it_does_not_fit() {
    let mut kept = run("a", 0);
    kept.filter = Some("login".into());
    kept.reused = vec![reused("web", "z")];
    let word = |text: &str| Some(text.to_owned());
    let none = Filter::default();
    let fits = [
        Filter {
            project: word(SHOP),
            ..none.clone()
        },
        Filter {
            project: word("shop"),
            ..none.clone()
        },
        Filter {
            worktree: word("/code/shop/main"),
            ..none.clone()
        },
        Filter {
            worktree: word("main"),
            ..none.clone()
        },
        Filter {
            worktree: word("shop/main/"),
            ..none.clone()
        },
        Filter {
            target: word("api"),
            ..none.clone()
        },
        Filter {
            target: word("web"),
            ..none.clone()
        },
        Filter {
            command: word("run"),
            ..none.clone()
        },
        Filter {
            result: word("passed"),
            ..none.clone()
        },
        Filter {
            starter: word("agent"),
            ..none.clone()
        },
        Filter {
            starter: word("claude"),
            ..none.clone()
        },
        Filter {
            starter: word("claude code"),
            ..none.clone()
        },
        Filter {
            fastgate: word("0.7.0"),
            ..none.clone()
        },
        Filter {
            filtered: Some(true),
            ..none.clone()
        },
    ];
    for filter in &fits {
        assert!(filter.keeps(&kept), "{filter:?}");
    }
    let leaves_out = [
        Filter {
            project: word("sho"),
            ..none.clone()
        },
        Filter {
            worktree: word("ain"),
            ..none.clone()
        },
        Filter {
            worktree: word("other"),
            ..none.clone()
        },
        Filter {
            target: word("ap"),
            ..none.clone()
        },
        Filter {
            command: word("gate"),
            ..none.clone()
        },
        Filter {
            result: word("failed"),
            ..none.clone()
        },
        Filter {
            starter: word("person"),
            ..none.clone()
        },
        Filter {
            starter: word("codex"),
            ..none.clone()
        },
        Filter {
            fastgate: word("0.7"),
            ..none.clone()
        },
        Filter {
            filtered: Some(false),
            ..none.clone()
        },
    ];
    for filter in &leaves_out {
        assert!(!filter.keeps(&kept), "{filter:?}");
    }
    assert!(none.keeps(&kept));
}

#[test]
fn a_starter_without_a_name_is_found_by_its_kind_alone() {
    let mut by_hand = run("a", 0);
    by_hand.started_by = Starter::Person;
    let asks = |name: &str| Filter {
        starter: Some(name.into()),
        ..Filter::default()
    };
    assert!(asks("person").keeps(&by_hand));
    assert!(!asks("").keeps(&by_hand));
    assert!(!asks("claude").keeps(&by_hand));
}

#[test]
fn a_name_means_a_project_with_or_without_its_hash_and_no_longer_name() {
    assert!(is_named(SHOP, "shop"));
    assert!(is_named("shop", "shop"));
    assert!(!is_named("shop-front-4f2a9c01d7be", "shop"));
    assert!(!is_named("shop-front", "shop"));
    assert!(!is_named("shop-4f2a9c01d7bz", "shop"));
}
