use super::*;

fn place(checkout: &str) -> Place {
    Place::new(Path::new("/h/cmake/one"), Path::new(checkout)).expect("text")
}

#[test]
fn text_names_the_files_of_this_checkout() {
    let place = place("/w/tree");
    let cases = [
        (
            "../fastgate-checkout/src/a.c:3:5: error: x",
            "/w/tree/src/a.c:3:5: error: x",
        ),
        (
            "In file included from ../../../fastgate-checkout/a.h:1,",
            "In file included from /w/tree/a.h:1,",
        ),
        (
            "CMake Error at /h/cmake/one/fastgate-checkout/CMakeLists.txt:3 (x):",
            "CMake Error at /w/tree/CMakeLists.txt:3 (x):",
        ),
        // A shared object names the folder it was made in.
        (
            "t.o: in `/h/cmake/two/build/../fastgate-checkout/t.c:9'",
            "t.o: in `/w/tree/t.c:9'",
        ),
        (
            "c++ -I/h/cmake/one/fastgate-checkout -c",
            "c++ -I/w/tree -c",
        ),
        (
            "&quot;../fastgate-checkout/a.c&quot;",
            "&quot;/w/tree/a.c&quot;",
        ),
        (
            "fastgate-checkouts and fastgate-checkout",
            "fastgate-checkouts and fastgate-checkout",
        ),
        (
            "/other/fastgate-checkout/a.c",
            "/other/fastgate-checkout/a.c",
        ),
        ("no path", "no path"),
    ];
    for (said, real) in cases {
        assert_eq!(place.real(said), real, "{said}");
    }
}

#[test]
fn a_list_at_the_top_of_the_build_names_the_checkouts_files() {
    let place = place("/w/my tree");
    let list = "lib/a.o: ../fastgate-checkout/lib/a.c \\\n /usr/include/stdio.h \\\n gen/b.h /h/cmake/one/fastgate-checkout/x\\ y.h\n\n../fastgate-checkout/lib/c.h:\n";
    let real = "lib/a.o: /w/my\\ tree/lib/a.c \\\n /usr/include/stdio.h \\\n gen/b.h /w/my\\ tree/x\\ y.h\n\n../fastgate-checkout/lib/c.h:\n";
    let cwd = Path::new("/h/cmake/one/build");
    assert_eq!(place.listed(list, cwd), real);
}

#[test]
fn a_list_of_a_folder_below_holds_whole_paths() {
    let place = place("/w/tree");
    let list = "lib/a.o: \\\n ../../fastgate-checkout/lib/a.c \\\n ../gen/b.h c.h\n";
    let real = "lib/a.o: \\\n /w/tree/lib/a.c \\\n /h/cmake/one/build/gen/b.h /h/cmake/one/build/lib/c.h\n";
    let cwd = Path::new("/h/cmake/one/build/lib");
    assert_eq!(place.listed(list, cwd), real);
}
