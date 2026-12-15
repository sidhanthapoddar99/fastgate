use super::*;

/// The sources of a small checkout. A file whose name starts with `test_` is a test.
fn sources<'a>(files: &[(&str, &'a str)]) -> Sources<'a> {
    let tests = files
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| is_test_file(name));
    Sources {
        files: files
            .iter()
            .map(|(name, text)| ((*name).to_owned(), Some(text.as_bytes())))
            .collect(),
        tests: tests.map(str::to_owned).collect(),
        ..Sources::default()
    }
}

fn changed(files: &[&str]) -> Vec<String> {
    files.iter().map(|file| (*file).to_owned()).collect()
}

const SHOP: [(&str, &str); 7] = [
    ("shop/__init__.py", ""),
    ("shop/cart.py", "from shop import price"),
    ("shop/price.py", ""),
    ("tests/test_cart.py", "from shop.cart import add"),
    ("tests/test_price.py", "import shop.price"),
    ("tests/test_other.py", "import os"),
    ("tests/test_edited.py", "import os"),
];

#[test]
fn a_test_that_reaches_the_change_is_placed_by_its_fewest_steps() {
    let steps = placed(&sources(&SHOP), &changed(&["shop/price.py"]));
    let expected = [("tests/test_cart.py", 2), ("tests/test_price.py", 1)];
    let expected: Steps = expected.map(|(file, n)| (file.to_owned(), n)).into();
    assert_eq!(steps, expected);
}

#[test]
fn a_changed_test_is_nearest_and_the_nearest_change_counts() {
    let edits = changed(&["tests/test_edited.py", "shop/cart.py", "shop/price.py"]);
    let steps = placed(&sources(&SHOP), &edits);
    assert_eq!(steps["tests/test_edited.py"], 0);
    assert_eq!(steps["tests/test_cart.py"], 1);
    assert_eq!(steps["tests/test_price.py"], 1);
    // A test that no known way leads from to the change keeps its place.
    assert!(!steps.contains_key("tests/test_other.py"));
}

#[test]
fn a_run_with_no_change_or_a_change_no_test_reaches_places_nothing() {
    assert_eq!(placed(&sources(&SHOP), &[]), Steps::new());
    let elsewhere = changed(&["README.md", "gone.py"]);
    assert_eq!(placed(&sources(&SHOP), &elsewhere), Steps::new());
}

#[test]
fn a_test_whose_file_was_not_read_is_placed_by_what_is_known() {
    let mut sources = sources(&SHOP);
    sources.files.insert("tests/test_cart.py".to_owned(), None);
    let steps = placed(&sources, &changed(&["shop/price.py"]));
    // Its own imports are unknown, so no way leads from it, and it keeps its place.
    assert!(!steps.contains_key("tests/test_cart.py"));
    assert_eq!(steps["tests/test_price.py"], 1);
}

#[test]
fn a_file_that_another_needs_starts_no_later_than_that_one() {
    let mut steps: Steps = [("b", 1), ("c", 3), ("near", 0)]
        .map(|(file, n)| (file.to_owned(), n))
        .into();
    let needs = [("b", "a"), ("a", "z"), ("c", "near")];
    let needs: Vec<_> = needs
        .iter()
        .map(|(file, need)| ((*file).to_owned(), (*need).to_owned()))
        .collect();
    keep_needs(&mut steps, &needs);
    let expected = [("a", 1), ("b", 1), ("c", 3), ("near", 0), ("z", 1)];
    let expected: Steps = expected.map(|(file, n)| (file.to_owned(), n)).into();
    assert_eq!(steps, expected);
}
