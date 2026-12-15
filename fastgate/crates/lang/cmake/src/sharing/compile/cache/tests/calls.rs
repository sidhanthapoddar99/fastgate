//! The cases where the words, the compiler, its variables or the source's own path differ.

use super::*;

#[test]
fn another_flag_is_a_miss_and_the_same_one_a_hit() {
    let main = light("printf(\"%d\", V);");
    let case = Case {
        main: &main,
        flags: [&["-DV=1"], &["-DV=2"]],
        before: None,
        after: None,
        between: &none,
    };
    check("flag", &case, [&["kept kept"], &["kept kept"]]);
    let same = Case {
        flags: [&["-DV=1"], &["-DV=1"]],
        ..case
    };
    check("same flag", &same, [&["kept hit"], &["kept hit"]]);
}

#[test]
fn the_moment_of_the_compile_is_never_kept() {
    let main = light("printf(\"%s\", __DATE__ \" \" __TIME__);");
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &none,
    };
    for other in [false, true] {
        let Some(lab) = Lab::new() else { return };
        lab.tree("a", case.main);
        lab.tree("b", case.main);
        let (first, _) = lab.build("a", &[], None, &[]);
        let (second, _) = lab.build(if other { "b" } else { "a" }, &[], None, &[]);
        assert!(
            first.how.contains("moment") && second.how.contains("moment"),
            "{first:?} {second:?}"
        );
    }
}

#[test]
fn a_source_that_names_its_own_path_serves_its_own_worktree_alone() {
    let files = "#include <fstream>\n#include <iostream>\n#include <string>\n#include \"x.h\"\n\
static std::string first(const std::string& path) { std::ifstream f(path); std::string s; std::getline(f, s); return s; }\n\
int main() { std::string file = __FILE__; std::cout << BODY; return 0; }\n";
    let file = files.replace("BODY", "file");
    let case = Case {
        main: &file,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &none,
    };
    check("file", &case, [&["kept hit"], &["kept kept"]]);
    let data = files.replace(
        "BODY",
        "first(file.substr(0, file.rfind(\"/\")) + \"/data.txt\")",
    );
    check(
        "file-data",
        &Case {
            main: &data,
            ..case
        },
        [&["kept hit"], &["kept kept"]],
    );
}

#[test]
fn a_define_that_names_the_worktree_serves_it_alone() {
    let main = "#include <fstream>\n#include <iostream>\n#include <string>\n#include \"x.h\"\n\
int main() { std::ifstream f(DATA_DIR \"/data.txt\"); std::string s; std::getline(f, s); std::cout << s; return 0; }\n";
    let flags: &[&str] = &["-DDATA_DIR=\"<root>/src\""];
    let case = Case {
        main,
        flags: [flags, flags],
        before: None,
        after: None,
        between: &none,
    };
    check("define-data", &case, [&["kept hit"], &["kept kept"]]);
}

#[test]
fn another_compiler_under_another_name_is_a_miss() {
    let main = light("printf(\"%d\", X + SIZE_OR_NOT);");
    for other in [false, true] {
        let Some(lab) = Lab::new() else { return };
        lab.tree("a", &main);
        lab.tree("b", &main);
        let first = lab.path("bin/first");
        let second = lab.path("bin/second");
        write(&first, "#!/bin/sh\nexec g++ -DSIZE_OR_NOT=1 \"$@\"\n");
        write(&second, "#!/bin/sh\nexec g++ -DSIZE_OR_NOT=5 \"$@\"\n");
        for program in [&first, &second] {
            fs::set_permissions(program, fs::Permissions::from_mode(0o755)).expect("a program");
        }
        let (one, _) = lab.build("a", &[], Some((&first, "first")), &[]);
        let (two, bare) = lab.build(
            if other { "b" } else { "a" },
            &[],
            Some((&second, "second")),
            &[],
        );
        assert_eq!(
            (one.printed.as_str(), two.printed.as_str(), bare.as_str()),
            ("2", "6", "6")
        );
        assert_eq!(two.how, "kept");
    }
}

#[test]
fn another_cpath_is_a_miss() {
    let main = "#include <stdio.h>\n#include <only_by_cpath.h>\nint main() { printf(\"%d\", CP); return 0; }\n";
    for other in [false, true] {
        let Some(lab) = Lab::new() else { return };
        lab.tree("a", main);
        lab.tree("b", main);
        for (n, tree) in [(1, "a"), (2, "a"), (1, "b"), (2, "b")] {
            lab.write(
                &format!("trees/{tree}/cpath{n}/only_by_cpath.h"),
                &format!("#define CP {n}\n"),
            );
        }
        let wrapped = |n: u32| {
            let program = lab.path(&format!("bin/cpath{n}"));
            let dir = "../fastgate-checkout";
            write(
                &program,
                &format!("#!/bin/sh\nCPATH={dir}/cpath{n} exec g++ \"$@\"\n"),
            );
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("a program");
            program
        };
        let (one, two) = (wrapped(1), wrapped(2));
        let first = lab
            .build(
                "a",
                &[],
                Some((&one, "g++")),
                &[("CPATH", "../fastgate-checkout/cpath1")],
            )
            .0;
        let tree = if other { "b" } else { "a" };
        let (second, bare) = lab.build(
            tree,
            &[],
            Some((&two, "g++")),
            &[("CPATH", "../fastgate-checkout/cpath2")],
        );
        assert_eq!(
            (
                first.printed.as_str(),
                second.printed.as_str(),
                bare.as_str()
            ),
            ("1", "2", "2")
        );
        assert_eq!(second.how, "kept");
    }
}

#[test]
fn two_worktrees_share_an_object_that_uses_file_in_a_header() {
    let main = "#include <stdio.h>\n#include \"log.h\"\nint main() { LOG(); here(); return 0; }\n";
    let header = "#define LOG() printf(\"%s %zu \", __FILE__, sizeof(__FILE__))\n\
static inline void here() { printf(\"%s\", __FILE__); }\n";
    let Some(lab) = Lab::new() else { return };
    for tree in ["a", "b"] {
        lab.tree(tree, main);
        lab.write(&format!("trees/{tree}/far/log.h"), header);
    }
    let (first, _) = lab.build("a", &[], None, &[]);
    let (second, bare) = lab.build("b", &[], None, &[]);
    assert_eq!((first.how.as_str(), second.how.as_str()), ("kept", "hit"));
    assert_eq!(second.printed, bare);
    assert_eq!(first.printed, bare);
    assert_eq!(
        bare,
        "../fastgate-checkout/src/main.cpp 34 ../fastgate-checkout/far/log.h"
    );
}
