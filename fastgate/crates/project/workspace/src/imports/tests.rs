use super::*;

mod javascript;
mod outward;
mod py;
mod pytest;
mod workspace;

/// A small checkout: each file with its text. A test file is one whose name says so.
struct Tree<'a> {
    files: Vec<(&'a str, &'a str)>,
    links: Vec<(&'a str, &'a str)>,
    always: Vec<&'a str>,
}

fn tree<'a>(files: &[(&'a str, &'a str)]) -> Tree<'a> {
    Tree {
        files: files.to_vec(),
        links: Vec::new(),
        always: Vec::new(),
    }
}

impl<'a> Tree<'a> {
    fn sources(&self) -> Sources<'a> {
        let owned = |path: &&str| (*path).to_owned();
        let test = |path: &&str| {
            let name = file_name(path);
            name.contains(".test.") || name.starts_with("test_") && name.ends_with(".py")
        };
        let files = self.files.iter();
        Sources {
            files: files
                .clone()
                .map(|(path, text)| (owned(path), Some(text.as_bytes())))
                .collect(),
            links: self
                .links
                .iter()
                .map(|(link, to)| (owned(link), owned(to)))
                .collect(),
            tests: files
                .map(|(path, _)| path)
                .filter(|path| test(path))
                .map(owned)
                .collect(),
            always: self.always.iter().map(owned).collect(),
        }
    }
}

/// The files that the test reaches besides itself. A wide test fails here.
#[track_caller]
fn reached<'r>(reach: &'r Reach, test: &str) -> Vec<&'r str> {
    assert_eq!(reach.wide(test), None);
    reach.files(test).filter(|file| *file != test).collect()
}

#[track_caller]
fn wide(reach: &Reach, test: &str, at: (&str, usize), why: &str) {
    let found = reach
        .wide(test)
        .unwrap_or_else(|| panic!("{test} is narrow, not {why} at {at:?}"));
    assert_eq!((found.file.as_str(), found.line), at);
    assert!(found.why.contains(why), "{}", found.why);
    assert!(
        reach.files(test).count() > 1,
        "a wide test names every file"
    );
}

fn chain(reach: &Reach, test: &str, file: &str) -> Vec<String> {
    let steps = reach.chain(test, file).unwrap_or_default();
    let say = |step: &Step| format!("{}:{} {} {}", step.from, step.line, step.why, step.to);
    steps.iter().map(say).collect()
}

#[test]
fn a_test_that_no_scan_knows_reaches_every_file() {
    let tree = tree(&[("a.py", ""), ("b.py", ""), ("test_a.py", "")]);
    let reach = python::scan(&tree.sources());
    assert_eq!(reach.files("test_new.py").count(), 3);
    assert_eq!(reach.chain("test_new.py", "a.py"), None);
    let mut sources = tree.sources();
    sources.tests.insert("test_gone.py".to_owned());
    let reach = python::scan(&sources);
    wide(&reach, "test_gone.py", ("test_gone.py", 0), "not known");
    // A config that Git does not list can load anything.
    sources.always.insert("own.py".to_owned());
    let reach = python::scan(&sources);
    wide(&reach, "test_a.py", ("own.py", 0), "not known");
    assert_eq!(reach.everywhere().count(), 3);
}

#[test]
fn a_file_without_its_bytes_reaches_everything() {
    let tree = tree(&[("a.py", ""), ("b.py", ""), ("test_a.py", "import a")]);
    let mut sources = tree.sources();
    sources.files.insert("a.py".to_owned(), None);
    wide(
        &python::scan(&sources),
        "test_a.py",
        ("a.py", 0),
        "not read",
    );
}

#[test]
fn a_file_that_every_test_loads_belongs_to_all_tests() {
    let mut tree = tree(&[
        ("setup.py", "import a"),
        ("a.py", ""),
        ("b.py", ""),
        ("test_a.py", ""),
    ]);
    tree.always.push("setup.py");
    let reach = python::scan(&tree.sources());
    assert_eq!(reached(&reach, "test_a.py"), ["a.py", "setup.py"]);
    assert_eq!(reach.everywhere().collect::<Vec<_>>(), ["a.py", "setup.py"]);
}
mod suite;
