//! Each row runs the same FIFO check on a literal, a folder and a glob.
//! Change only an ancestor of the input, leaving the immediate folder intact.
use super::{COMMAND, Project, fifo, fs, symlink, verify};

#[derive(Clone, Copy)]
enum Route {
    Direct,
    Written,
    Intermediate,
    Resolved,
}
use Route::*;

fn swap(route: Route, tail: &str, form: &str) {
    let base = match route {
        Direct | Written => "out",
        Intermediate => "out/hops",
        Resolved => "out/versions",
    };
    let live = format!("{base}/live/{tail}");
    let read = match route {
        Direct => live.clone(),
        Written => format!("{live}/current"),
        Intermediate | Resolved => "out/current".to_owned(),
    };
    let pattern = format!("{read}{form}");
    let p = Project::command(&format!("{COMMAND}reads=['{pattern}']\ntimeout='15s'\n"));
    p.write(".fastignore", "/out/\n");
    p.write(".gitignore", "/out/\n");
    for (tree, value) in [("live", "old\n"), ("next", "present\n")] {
        let dir = format!("{base}/{tree}/{tail}");
        if matches!(route, Written | Intermediate) {
            let dest = format!("out/values/{tree}");
            p.write(&format!("{dest}/optional.in"), value);
            fs::create_dir_all(p.root().join(&dir)).unwrap();
            symlink(p.root().join(dest), p.root().join(dir).join("current")).unwrap();
        } else {
            p.write(&format!("{dir}/optional.in"), value);
        }
    }
    if matches!(route, Intermediate | Resolved) {
        let to = live.strip_prefix("out/").unwrap();
        let suffix = if matches!(route, Intermediate) {
            "/current"
        } else {
            ""
        };
        symlink(format!("{to}{suffix}"), p.root().join("out/current")).unwrap();
    }
    let script = fifo(
        &format!("{read}/optional.in"),
        &format!("mv {base}/live {base}/saved && mv {base}/next {base}/live"),
        &format!("mv {base}/live {base}/next && mv {base}/saved {base}/live"),
    );
    p.write("note", &script);
    verify(&p, &pattern, &format!("{read}/optional.in"), true);
}

macro_rules! forms {
    ($name:ident, $route:ident, $tail:literal) => {
        mod $name {
            use super::*;
            #[test]
            fn literal() {
                swap($route, $tail, "/optional.in");
            }
            #[test]
            fn folder() {
                swap($route, $tail, "");
            }
            #[test]
            fn glob() {
                swap($route, $tail, "/*.in");
            }
        }
    };
}

forms!(plain, Direct, "sub");
forms!(plain_deep, Direct, "a/b/sub");
forms!(before_link, Written, "sub");
forms!(before_link_deep, Written, "a/b/sub");
forms!(between_links, Intermediate, "sub");
forms!(between_links_deep, Intermediate, "a/b/sub");
forms!(after_link, Resolved, "sub");
forms!(after_link_deep, Resolved, "a/b/sub");
