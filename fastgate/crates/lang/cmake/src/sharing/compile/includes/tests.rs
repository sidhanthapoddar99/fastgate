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
    assert!(scan(b"#include \\\n  \"x.h\"\n").computed);
    assert!(scan(b"const char *t = __TIMESTAMP__;").timestamp);
}
