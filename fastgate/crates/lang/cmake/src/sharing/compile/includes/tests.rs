use super::*;

#[test]
fn every_way_to_name_a_header_is_read() {
    let text = b"#include <stdio.h>\n  #  include \"x.h\"\n#include_next <limits.h>\n\
#import \"y.h\"\n#embed \"data.bin\"\n#if __has_include(\"extra.h\") && __has_include_next(<z.h>)\n\
#endif\n#ifdef __has_include\n#endif\n/* __has_include in prose */\n#includes_nothing\n";
    let found = scan(text);
    assert_eq!(found.quoted, ["data.bin", "extra.h", "x.h", "y.h"]);
    assert_eq!(found.angled, ["limits.h", "stdio.h", "z.h"]);
    assert!(!found.computed && !found.date && !found.timestamp);
}

#[test]
fn a_name_from_a_macro_and_the_time_of_the_compile_are_marked() {
    let found = scan(b"#define H \"x.h\"\n#include H\nconst char *t = __TIME__;\n");
    assert!(found.computed && found.date && !found.timestamp);
    assert!(scan(b"#define H \"x.h\"\n#if __has_include(H)\n#endif\n").asked_computed);
    assert!(!scan(b"#define H \"x.h\"\n#include H\n").asked_computed);
    assert!(scan(b"const char *t = __TIMESTAMP__;").timestamp);
}

#[test]
fn a_comment_or_a_joined_line_hides_no_name() {
    let text = b"#\\\ninclude \"a.h\"\n/* x */ #include \"b.h\"\n#include <c/*d.h>\n\
#if __has_include(/* optional */\n \"e.h\")\n#endif\n// #include \"f.h\"\n\
/* #include \"g.h\" */\nconst char *s = \"/* #include \\\"h.h\\\"\";\n";
    let found = scan(text);
    assert_eq!(found.quoted, ["a.h", "b.h", "e.h"]);
    assert_eq!(found.angled, ["c/*d.h"]);
    assert!(!found.computed && !found.asked_computed);
}

#[test]
fn a_macro_named_like_an_ask_is_no_ask() {
    let found = scan(b"#ifndef __has_include\n#  define __has_include( x ) false\n#endif\n");
    assert!(!found.asked_computed && !found.computed);
}
