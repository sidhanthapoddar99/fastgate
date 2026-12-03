use crate::common::{Tree, found};
use fastgate_answer::{End, Kind, LastLink, Refused, Root, Step};
use rustix::io::Errno;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

fn labels(steps: &[Step]) -> Vec<String> {
    steps
        .iter()
        .map(|step| match step {
            Step::Enter { label, .. } => format!("enter {}", label.display()),
            Step::Link { label, target, .. } => format!(
                "link {} -> {}",
                label.display(),
                String::from_utf8_lossy(target)
            ),
        })
        .collect()
}

#[test]
fn a_relative_link_chain_inside_the_root_gives_one_link_per_hop() {
    let tree = Tree::new();
    tree.write("c", b"end");
    tree.link("b", "c");
    tree.link("a", "b");
    let resolution = tree.root.resolve(Path::new("a"), LastLink::Follow);
    assert_eq!(labels(&resolution.steps), ["link a -> b", "link b -> c"]);
    assert_eq!(found(&resolution.end), (Path::new("c"), Kind::File));

    let kept = tree.root.resolve(Path::new("a"), LastLink::Stop);
    assert!(kept.steps.is_empty());
    assert_eq!(found(&kept.end), (Path::new("a"), Kind::Link));
}

#[test]
fn a_tool_link_climbs_back_into_its_package() {
    let tree = Tree::new();
    tree.write("node_modules/typescript/bin/tsc", b"#!/usr/bin/env node\n");
    tree.mkdir("node_modules/.bin");
    tree.link("node_modules/.bin/tsc", "../typescript/bin/tsc");
    let resolution = tree
        .root
        .resolve(Path::new("node_modules/.bin/tsc"), LastLink::Follow);
    assert_eq!(
        labels(&resolution.steps),
        [
            "enter node_modules",
            "enter node_modules/.bin",
            "link node_modules/.bin/tsc -> ../typescript/bin/tsc",
            "enter node_modules/typescript",
            "enter node_modules/typescript/bin",
        ]
    );
    assert_eq!(
        found(&resolution.end),
        (Path::new("node_modules/typescript/bin/tsc"), Kind::File)
    );
}

#[test]
fn the_first_missing_component_carries_the_errno() {
    let tree = Tree::new();
    tree.write("file", b"x");
    let absent = tree
        .root
        .resolve(Path::new("gone/deeper/name"), LastLink::Follow);
    assert!(absent.steps.is_empty());
    assert_eq!(
        absent.end,
        End::Missing {
            label: "gone".into(),
            errno: Errno::NOENT
        }
    );
    let not_dir = tree.root.resolve(Path::new("file/name"), LastLink::Follow);
    assert_eq!(labels(&not_dir.steps), ["enter file"]);
    assert_eq!(
        not_dir.end,
        End::Missing {
            label: "file/name".into(),
            errno: Errno::NOTDIR
        }
    );
}

#[test]
fn a_link_loop_ends_in_eloop() {
    let tree = Tree::new();
    tree.link("a", "b");
    tree.link("b", "a");
    let resolution = tree.root.resolve(Path::new("a"), LastLink::Follow);
    assert!(matches!(
        resolution.end,
        End::Missing {
            errno: Errno::LOOP,
            ..
        }
    ));
}

#[test]
fn a_path_that_leaves_the_root_ends_with_the_rest_as_an_absolute_path() {
    let tree = Tree::new();
    tree.write("outside/x", b"x");
    tree.mkdir("checkout");
    let checkout = Root::pin(&tree.path("checkout")).unwrap();
    std::os::unix::fs::symlink("../outside", tree.path("checkout/up")).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", tree.path("checkout/abs")).unwrap();

    let up = checkout.resolve(Path::new("up/x/"), LastLink::Follow);
    assert_eq!(
        up.end,
        End::Escaped {
            rest: tree.path("outside/x/"),
            hops: 1
        },
        "a trailing slash stays in the rest"
    );
    let climb = checkout.resolve(Path::new("../outside/x"), LastLink::Follow);
    assert_eq!(
        climb.end,
        End::Escaped {
            rest: tree.path("outside/x"),
            hops: 0
        }
    );
    let absolute = checkout.resolve(Path::new("abs"), LastLink::Follow);
    assert_eq!(
        absolute.end,
        End::Escaped {
            rest: PathBuf::from("/etc/hostname"),
            hops: 1
        }
    );
    assert_eq!(labels(&absolute.steps), ["link abs -> /etc/hostname"]);
}

/// A folder below `/` that is another file system's mount point. Linux mounts at least one of
/// these in every environment the tests run in, so finding none fails rather than skips.
fn a_mount_below_slash() -> &'static str {
    let slash = fs::metadata("/").expect("stat /").dev();
    ["proc", "sys", "dev", "run"]
        .into_iter()
        .find(|name| fs::metadata(Path::new("/").join(name)).is_ok_and(|meta| meta.dev() != slash))
        .expect("no mount point below / to cross: /proc, /sys, /dev and /run share its device")
}

#[test]
fn a_mount_crossing_is_refused() {
    let host = Root::pin(Path::new("/")).unwrap();
    let mount = a_mount_below_slash();
    let below = format!("{mount}/anything");
    let resolution = host.resolve(Path::new(&below), LastLink::Follow);
    assert_eq!(
        resolution.end,
        End::Refused {
            label: mount.into(),
            why: Refused::Crossed
        }
    );
    assert_eq!(host.stat(Path::new(mount)), Err(Refused::Crossed));
    assert_eq!(host.stat(Path::new(&below)), Err(Refused::Crossed));
}

#[test]
fn the_root_itself_resolves_to_its_own_stamp() {
    let tree = Tree::new();
    let resolution = tree.root.resolve(Path::new(""), LastLink::Follow);
    assert_eq!(found(&resolution.end), (Path::new(""), Kind::Directory));
}

/// `count` links in `folder`, each to the next, the last to `last`.
fn chain(tree: &Tree, folder: &str, count: usize, last: &str) {
    for at in 0..count {
        let target = if at + 1 == count {
            last.to_owned()
        } else {
            format!("l{}", at + 1)
        };
        tree.link(&format!("{folder}/l{at}"), &target);
    }
}

/// The kernel allows 40 links in one lookup, counted across the whole path, so a lookup that
/// leaves one root carries its count into the next.
#[test]
fn the_link_limit_counts_across_roots_as_in_the_kernel() {
    for (inside, outside, kernel_loops) in [(30, 10, false), (30, 11, true)] {
        let tree = Tree::new();
        tree.write("outside/end", b"x");
        tree.mkdir("checkout");
        chain(&tree, "outside", outside, "end");
        chain(
            &tree,
            "checkout",
            inside,
            &tree.path("outside/l0").display().to_string(),
        );
        let kernel = fs::metadata(tree.path("checkout/l0")).map_err(|e| e.raw_os_error());
        assert_eq!(kernel.is_err(), kernel_loops, "{inside} + {outside} links");
        if kernel_loops {
            assert_eq!(kernel.err(), Some(Some(Errno::LOOP.raw_os_error())));
        }

        let checkout = Root::pin(&tree.path("checkout")).unwrap();
        let first = checkout.resolve(Path::new("l0"), LastLink::Follow);
        let End::Escaped { rest, hops } = first.end else {
            panic!("expected an escape, got {:?}", first.end);
        };
        assert_eq!(
            (rest.as_path(), hops),
            (tree.path("outside/l0").as_path(), 30)
        );
        let host = Root::pin(&tree.path("outside")).unwrap();
        let rest = rest.strip_prefix(tree.path("outside")).unwrap();
        let second = host.resolve_after(rest, LastLink::Follow, hops);
        match second.end {
            End::Missing { errno, .. } => assert!(kernel_loops && errno == Errno::LOOP),
            End::Found { label, .. } => assert!(!kernel_loops && label == Path::new("end")),
            other => panic!("unexpected end {other:?}"),
        }
    }
}
