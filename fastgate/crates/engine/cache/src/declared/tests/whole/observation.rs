//! The ignored walks of one look read each folder and package record on disk once, whatever
//! filters each consumer applies. A later look reads them again.

use super::*;
use crate::files::tests::{OnDisk, taken_on_disk};

type Parts = [(&'static str, [u8; 32]); 3];

fn checkout() -> Checkout {
    let checkout = Checkout::new("");
    checkout.write(
        ".gitignore",
        "/target/\n/app/dist/\nnode_modules/\n/app/gen/\n",
    );
    for name in ["left", "right"] {
        let manifest = format!("app/node_modules/{name}/package.json");
        checkout.write(&manifest, r#"{"version":"1.0.0"}"#);
        checkout.write(&format!("app/node_modules/{name}/index.js"), "");
    }
    checkout.write("app/gen/common.txt", "common");
    checkout.write("app/gen/extra.txt", "extra");
    checkout.write("app/gen/out/made.txt", "made");
    checkout
}

/// The keys of two consumers that differ in what they read and where their tools write, taken in
/// one look when `shared`, else each in a look of its own, with what their walks read from disk.
fn consumers(checkout: &Checkout, shared: bool) -> (Vec<Parts>, Vec<(OnDisk, PathBuf)>) {
    let root = checkout.dir.path().join("app");
    let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let reads = globs(&["gen/extra.txt"]);
    let outputs = [project.root.join("gen/out")];
    let request = |private: bool| {
        let mut request = request_for_project(&project, &project.root, &[]);
        request.over = Over::Whole(Sees::Everything);
        if private {
            request.around.reads = &reads;
            request.around.outputs = &outputs;
        }
        request
    };
    let requests = [request(false), request(true)];
    taken_on_disk();
    let one = shared.then(|| look(&requests[0]).unwrap());
    let mut parts = Vec::new();
    for request in &requests {
        let own;
        let listing = match &one {
            Some(listing) => listing,
            None => {
                own = look(request).unwrap();
                &own
            }
        };
        let inputs = collect_shared_verdict(request, &Derived::default(), listing, deadline());
        parts.push(inputs.unwrap().whole().unwrap().parts());
    }
    (parts, taken_on_disk())
}

fn times(read: &[(OnDisk, PathBuf)], what: OnDisk, checkout: &Checkout, path: &str) -> usize {
    let full = fastgate_base::path::canonical(checkout.dir.path()).unwrap();
    let full = full.join(path);
    let full = full.to_str().unwrap().trim_end_matches('/');
    let same = |(kind, at): &&(OnDisk, PathBuf)| *kind == what && at.to_str() == Some(full);
    read.iter().filter(same).count()
}

#[test]
fn one_look_reads_a_common_folder_and_package_record_once_for_every_consumer() {
    let checkout = checkout();
    let (alone, _) = consumers(&checkout, false);
    assert_ne!(alone[0], alone[1], "the consumers' keys differ");
    let (shared, read) = consumers(&checkout, true);
    assert_eq!(shared, alone, "sharing changes no key");
    let once = |what, path| times(&read, what, &checkout, path);
    assert_eq!(once(OnDisk::Inventory, ""), 1, "{read:?}");
    assert_eq!(once(OnDisk::Folder, "app/node_modules"), 1, "{read:?}");
    assert_eq!(once(OnDisk::Folder, "app/gen"), 1, "{read:?}");
    let manifest = "app/node_modules/left/package.json";
    assert_eq!(once(OnDisk::Record, manifest), 1, "{read:?}");
    // A later look reads everything again and sees the edit of the shared record.
    checkout.write(manifest, r#"{"version":"2.0.0"}"#);
    let (edited, read) = consumers(&checkout, true);
    assert_ne!(edited[0], shared[0]);
    assert_ne!(edited[1], shared[1]);
    assert_eq!(times(&read, OnDisk::Record, &checkout, manifest), 1);
    assert_eq!(edited, consumers(&checkout, false).0);
}
