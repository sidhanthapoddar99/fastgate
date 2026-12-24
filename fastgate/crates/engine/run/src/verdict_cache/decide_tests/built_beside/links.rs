//! What a step names or starts through a link, and a program that it starts by itself.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

fn executable(c: &Checkout, path: &str) {
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(c.loaded.root.join(path), mode).unwrap();
}

#[test]
fn what_a_step_names_through_a_link_stops_the_consumer_too() {
    let build = |c: &Checkout| put(c, PROGRAM, "built");
    for (named, there) in [
        ("web/linked/**", &[true, false][..]),
        ("web/linked", &[true, false]),
        ("web/**", &[true, false]),
        // A step has no key while the one file that it names is not there.
        ("web/linked/app", &[true]),
    ] {
        for &there in there {
            let inputs = format!("inputs=['seed','{named}']");
            let c = if there {
                built(&inputs)
            } else {
                beside(&inputs)
            };
            put(&c, "out/build/other", "older");
            symlink("../out/build", c.loaded.root.join("web/linked")).unwrap();
            let found = starts(&c, build, all);
            assert_eq!(found, Starts::Not, "{named}, there before: {there}");
        }
    }
}

/// A step that names its `inputs` can still leave out its own script or program.
#[test]
fn a_script_or_program_that_a_step_starts_still_stops_the_consumer() {
    const SCRIPT: &str = "notes/make";
    // The last three are behind a link that Git tracks: to the folder, or to the file.
    for (command, link) in [
        ("'sh','notes/make'", None),
        ("'notes/make'", None),
        ("'env','sh','notes/make'", None),
        ("'sh','tools/make'", Some(("notes", "tools"))),
        ("'sh','web/make'", Some(("../notes/make", "web/make"))),
        ("'web/make'", Some(("../notes/make", "web/make"))),
    ] {
        let mut c = beside(SAYS);
        put(&c, SCRIPT, "#!/bin/sh\ntrue\n");
        executable(&c, SCRIPT);
        if let Some((to, at)) = link {
            symlink(to, c.loaded.root.join(at)).unwrap();
        }
        let step = format!("[step.build]\ncommand=[{command}]\n{SAYS}\n");
        c.write("fastgate.toml", &step);
        recommit(&mut c);
        let edit = |c: &Checkout| put(c, SCRIPT, "#!/bin/sh\nfalse\n");
        assert_eq!(starts(&c, edit, none), Starts::Not, "{command}");
    }
}
