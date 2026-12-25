//! A version manager can leave an executable stand-in even on a machine without Go.
use super::*;

#[test]
fn a_stand_in_without_a_go_version_costs_no_pass_and_no_warning() {
    let plain = "  plain:\n    type: test\n    run: [sh, -c, echo go test]\n    reads: []\n    \
                 container-images: ['fixture:1']\n";
    let guard = Service::new(plain);
    let bin = guard.dir.path().join("bin");
    let mise = "#!/bin/sh\ncase $1 in config) echo '[]';; bin-paths) ;; *) exit 1;; esac\n";
    common::write_script(&bin.join("mise"), mise);
    fs::remove_file(bin.join("go")).unwrap();
    std::os::unix::fs::symlink(bin.join("mise"), bin.join("go")).unwrap();
    for state in ["fresh", "reused"] {
        let (doc, code) = guard.check(&["app.plain"]);
        assert_eq!(code, 0, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
        assert!(!doc["diagnostics"].to_string().contains("GOFLAGS"), "{doc}");
    }
}
