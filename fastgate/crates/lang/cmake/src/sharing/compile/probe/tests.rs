use super::*;

#[test]
fn the_folders_a_compiler_says_and_the_missing_ones_are_read() {
    let said = "ignoring nonexistent directory \"/usr/local/include/x86_64-linux-gnu\"\n\
ignoring duplicate directory \"/usr/include\"\n#include \"...\" search starts here:\n\
#include <...> search starts here:\n /usr/include/c++/13\n /usr/include\n\
 /System/Library/Frameworks (framework directory)\nEnd of search list.\n";
    let own = read(said).expect("folders");
    assert_eq!(
        own.folders,
        [
            "/usr/local/include/x86_64-linux-gnu",
            "/usr/include/c++/13",
            "/usr/include",
            "/System/Library/Frameworks"
        ]
    );
    assert!(own.frameworks);
    assert!(read("cc1: error\n").is_none());
}
