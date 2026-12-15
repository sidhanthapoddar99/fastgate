use super::*;
use crate::imports::python;

fn steps(pairs: &[(&str, usize)]) -> Steps {
    pairs
        .iter()
        .map(|(file, n)| ((*file).to_owned(), *n))
        .collect()
}

#[test]
fn a_test_is_placed_by_its_fewest_steps_and_one_no_way_leads_from_is_not() {
    let files = [
        ("shop/__init__.py", ""),
        ("shop/cart.py", "from shop import price"),
        ("shop/price.py", ""),
        ("test_cart.py", "from shop.cart import add"),
        ("test_other.py", "import os"),
    ];
    let sources = Sources {
        files: files
            .iter()
            .map(|(name, text)| ((*name).to_owned(), Some(text.as_bytes())))
            .collect(),
        tests: ["test_cart.py", "test_other.py", "test_gone.py"]
            .map(str::to_owned)
            .into(),
        ..Sources::default()
    };
    let reach = python::scan(&sources);
    let changed = ["shop/price.py".to_owned(), "test_other.py".to_owned()];
    let found = placed(&reach, &sources.tests, &changed);
    assert_eq!(found, steps(&[("test_cart.py", 2), ("test_other.py", 0)]));
    assert_eq!(placed(&reach, &sources.tests, &[]), Steps::new());
}

#[test]
fn an_answer_is_written_only_while_the_run_reads_it_and_when_it_names_a_file() {
    let folder = tempfile::tempdir().expect("a folder");
    let file = folder.path().join("near");
    let open = Mutex::new(true);
    write(&open, &file, &Steps::new());
    assert!(!file.exists());
    *open.lock().expect("the gate") = false;
    write(&open, &file, &steps(&[("a.test.ts", 1)]));
    assert!(!file.exists());
    *open.lock().expect("the gate") = true;
    write(&open, &file, &steps(&[("a.test.ts", 1)]));
    let text = std::fs::read_to_string(&file).expect("the answer");
    assert_eq!(text, r#"{"a.test.ts":1}"#);
}

#[test]
fn dropping_the_work_closes_its_answer() {
    let folder = tempfile::tempdir().expect("a folder");
    // No checkout here, so the work ends without an answer, and the drop still closes the gate.
    let near = Near::start(
        folder.path().to_owned(),
        |_| false,
        folder.path().join("near"),
        |_| Steps::new(),
    );
    let open = Arc::clone(&near.open);
    drop(near);
    assert!(!*open.lock().expect("the gate"));
}
