//! A declared read that appears, is written again or has a folder above it swapped while the command
//! runs. The command may have read other bytes than the two looks beside it, so it stores no pass,
//! also when all is back at its end.

use super::*;
use fastgate_base::fs::link::symlink;

const CAME: &str = "a declared read appeared during the command";
const MOVED: &str = "a folder covered by a declared read changed during the command";
const AGAIN: &str = "was written during the command and holds what it held before";

const READ: &str = "out/sub/optional.in";

/// A project whose target reads `read`. The ignore list names `out`, and Git ignores `hidden`.
fn reading(read: &str, hidden: &str) -> Checkout {
    let mut checkout = Checkout::new(&format!("reads = ['{read}']\n"));
    checkout.alone = true;
    checkout.write(".git/info/exclude", hidden);
    commit_rules(checkout.dir.path(), "app/.fastignore", "/out/\n");
    checkout
}

fn write(checkout: &Checkout, path: &str, text: &str) {
    checkout.write(&format!("app/{path}"), text);
}

fn at(checkout: &Checkout, path: &str) -> PathBuf {
    checkout.dir.path().join("app").join(path)
}

fn moves(checkout: &Checkout, from: &str, to: &str) {
    fs::rename(at(checkout, from), at(checkout, to)).unwrap();
}

/// Waits until the clock of the file system has moved on, so that the next change shows in a time.
fn next_tick(checkout: &Checkout) {
    let probe = checkout.dir.path().join(".git/tick");
    let written = || {
        fs::write(&probe, "").unwrap();
        fs::metadata(&probe).unwrap().modified().unwrap()
    };
    let first = written();
    while written() == first {}
}

/// A run that changes nothing stores its pass, and one that makes `change` says `why` it does not.
#[track_caller]
fn refuses(checkout: &Checkout, name: &str, (change, why): (impl FnOnce(&Checkout), &str)) {
    assert_eq!(checkout.published(|_| {}), None, "{name}");
    let said = checkout.published(|now| {
        next_tick(now);
        change(now);
    });
    let said = said.unwrap_or_default();
    assert!(said.contains(why), "{name}: {why}: {said}");
}

fn appears(checkout: &Checkout) {
    write(checkout, READ, "present");
}

fn comes_and_goes(checkout: &Checkout) {
    appears(checkout);
    checkout.remove(&format!("app/{READ}"));
}

fn is_put_back(checkout: &Checkout) {
    appears(checkout);
    write(checkout, READ, "old");
}

fn is_in_another_folder(checkout: &Checkout) {
    moves(checkout, "out/sub", "out/saved");
    appears(checkout);
    moves(checkout, "out/sub", "../.git/temporary");
    moves(checkout, "out/saved", "out/sub");
}

/// Git ignores all of `out`, only the file, or nothing there.
const ALL: &str = "/app/out/\n";
const FILE: &str = "*.in\n";
const NOTHING: &str = "";

#[test]
fn a_declared_read_that_is_there_only_during_the_run_stores_no_pass() {
    type Change = fn(&Checkout);
    // What the target reads, what Git ignores, what is there before, and what happens.
    let rows: [(&str, &str, &[&str], Change, &str); 14] = [
        (READ, ALL, &["keep"], appears, CAME),
        (READ, ALL, &["keep"], comes_and_goes, MOVED),
        (READ, ALL, &["optional.in"], is_put_back, AGAIN),
        (READ, ALL, &["optional.in"], is_in_another_folder, MOVED),
        ("out/sub", ALL, &["keep"], comes_and_goes, MOVED),
        ("out", ALL, &["keep"], comes_and_goes, MOVED),
        ("out/sub/*.in", ALL, &["keep"], appears, CAME),
        ("out/sub/*.in", ALL, &["keep"], comes_and_goes, MOVED),
        ("out/sub/*.in", ALL, &["another.in"], comes_and_goes, MOVED),
        ("out/*/*.in", ALL, &["keep"], comes_and_goes, MOVED),
        ("out/**/*.in", ALL, &["keep"], comes_and_goes, MOVED),
        ("out/*/*.in", FILE, &["keep"], comes_and_goes, MOVED),
        ("out/*/*.in", NOTHING, &[], comes_and_goes, MOVED),
        ("out/*/*.in", FILE, &["keep"], appears, CAME),
    ];
    for (read, hidden, before, change, why) in rows {
        let checkout = reading(read, hidden);
        fs::create_dir_all(at(&checkout, "out/sub")).unwrap();
        for file in before {
            write(&checkout, &format!("out/sub/{file}"), "old");
        }
        if hidden == FILE {
            git(checkout.dir.path(), &["add", "app/out/sub/keep"]);
        }
        let name = format!("{read} with {before:?} and {hidden:?} ignored");
        refuses(&checkout, &name, (change, why));
    }
}

#[test]
fn a_read_through_a_link_that_is_there_only_during_the_run_stores_no_pass() {
    type Change = fn(&Checkout);
    let rows: [(&str, Change, &str); 4] = [
        ("out/current", comes_and_goes, MOVED),
        ("out/current/optional.in", is_in_another_folder, MOVED),
        ("out/current/*.in", comes_and_goes, MOVED),
        ("out/current.in", is_put_back, AGAIN),
    ];
    for (read, change, why) in rows {
        let checkout = reading(read, ALL);
        write(&checkout, "out/sub/keep", "old");
        if read.ends_with("optional.in") || read == "out/current.in" {
            write(&checkout, READ, "old");
        }
        symlink("sub".as_ref(), &at(&checkout, "out/current")).unwrap();
        symlink("sub/optional.in".as_ref(), &at(&checkout, "out/current.in")).unwrap();
        refuses(&checkout, read, (change, why));
    }
}

/// Nobody can say which folder would have to stay the same, so nothing is kept.
#[test]
fn a_missing_file_read_through_a_link_is_refused_before_the_run() {
    let checkout = reading("out/current/optional.in", ALL);
    write(&checkout, "out/sub/keep", "old");
    symlink("sub".as_ref(), &at(&checkout, "out/current")).unwrap();
    let refused = checkout.inputs(Sees::Everything, &[]).err().unwrap();
    let text = "has an unresolved link destination or missing declared input";
    assert!(refused.0.contains(text), "{}", refused.0);
}

/// Where the read passes the folder that is swapped: without a link, on the way to one, between two,
/// or behind the last one.
#[derive(Clone, Copy, Debug)]
enum Route {
    Direct,
    Before,
    Between,
    Behind,
}

/// A checkout whose target reads the `form` of a folder `tail` below `live` by `route`, with `next`
/// beside `live`, and the folder that holds the two.
fn swapped(route: Route, tail: &str, form: &str) -> (Checkout, &'static str) {
    let base = match route {
        Route::Direct | Route::Before => "out",
        Route::Between => "out/hops",
        Route::Behind => "out/versions",
    };
    let live = format!("{base}/live/{tail}");
    let read = match route {
        Route::Direct => live.clone(),
        Route::Before => format!("{live}/current"),
        Route::Between | Route::Behind => "out/current".to_owned(),
    };
    let checkout = reading(&format!("{read}{form}"), ALL);
    for tree in ["live", "next"] {
        let folder = format!("{base}/{tree}/{tail}");
        if matches!(route, Route::Before | Route::Between) {
            let values = format!("out/values/{tree}");
            write(&checkout, &format!("{values}/optional.in"), tree);
            fs::create_dir_all(at(&checkout, &folder)).unwrap();
            let link = at(&checkout, &folder).join("current");
            symlink(&at(&checkout, &values), &link).unwrap();
        } else {
            write(&checkout, &format!("{folder}/optional.in"), tree);
        }
    }
    let first = live.strip_prefix("out/").unwrap();
    let first = match route {
        Route::Between => format!("{first}/current"),
        _ => first.to_owned(),
    };
    if matches!(route, Route::Between | Route::Behind) {
        symlink(first.as_ref(), &at(&checkout, "out/current")).unwrap();
    }
    (checkout, base)
}

/// No file and no folder of the read itself changes, only one above it.
#[test]
fn a_folder_above_a_declared_read_that_is_swapped_and_put_back_stores_no_pass() {
    for route in [Route::Direct, Route::Before, Route::Between, Route::Behind] {
        for tail in ["sub", "a/b/sub"] {
            for form in ["/optional.in", "", "/*.in"] {
                let (checkout, base) = swapped(route, tail, form);
                let [live, next, saved] =
                    ["live", "next", "saved"].map(|name| format!("{base}/{name}"));
                let swap = |now: &Checkout| {
                    moves(now, &live, &saved);
                    moves(now, &next, &live);
                    moves(now, &live, &next);
                    moves(now, &saved, &live);
                };
                let name = format!("{route:?} {tail}{form}");
                refuses(&checkout, &name, (swap, MOVED));
            }
        }
    }
}
