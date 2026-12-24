//! Names that can hold a secret. Whoever reads the graph's files finds none in them.

use super::asked::proved;
use super::*;

/// What the files of the graph hold of `secret`.
fn found_in(folder: &Path, secret: &str) -> usize {
    let files = fs::read_dir(folder).expect("the graph's folder");
    let files = files.filter_map(|file| fs::read(file.expect("a file").path()).ok());
    let has = |bytes: &Vec<u8>| {
        bytes
            .windows(secret.len())
            .any(|it| it == secret.as_bytes())
    };
    files.filter(has).count()
}

#[test]
fn a_name_with_a_secret_is_masked_and_leaves_the_question_open() {
    for name in ["a.h", "s3cret.h"] {
        let case = Case::new();
        let header = case.compiled(name, "old");
        let row = case.row("one", End::Green);
        let row = row.rests_on(case.root(), [&header], []);
        case.keep(1, row);
        assert_eq!(found_in(&case.graph, "a.h"), usize::from(name == "a.h"));
        assert_eq!(found_in(&case.graph, "s3cret"), 0, "{name}");
        let reply = case.reply(case.question("one"));
        match name {
            "a.h" => drop(proved(reply)),
            _ => {
                let why = "a file with a name that is masked or no text may have changed since the \
                           run looked at its passes";
                assert_eq!(reply, Reply::Unknown(why.into()));
            }
        }
    }
}
