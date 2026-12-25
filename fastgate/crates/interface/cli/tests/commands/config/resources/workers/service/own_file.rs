//! A service whose own command writes one of the files that count for it.
use super::*;

/// A log that stands in the command is taken for a file that the command reads.
#[test]
fn a_file_that_the_service_writes_itself_is_named_with_the_way_out() {
    let boundary = "\
paths: ['**']
custom:
  a: { type: test, run: [sh, -c, 'true'], reads: [], resources: [db.s] }
";
    let service = "\
services:
  s:
    run: [sh, -c, 'echo started >> logs/db.log']
    ready: [sh, -c, 'true']
    cleanup: [sh, -c, 'true']
    reads: []
";
    project(boundary, &[("logs/other.log", "")], |p, _, env| {
        let root = p.dir.path();
        common::write(root, ".fastgate/resources/db.yaml", service);
        common::commit(root, "a service with a log");
        for before in ["", "from the last time\n"] {
            common::write(root, "logs/db.log", before);
            let (doc, out) = p.json(&["run", "api.a", "--json"], env);
            assert_eq!(out.status.code(), Some(3), "{doc:#}");
            let why = "`logs/db.log` counts as a file of the service `db.s`, and it changed while \
                       the commands of the service ran. If one of them writes it, name it in \
                       `writes`. If not, run again";
            assert!(doc.to_string().contains(why), "{doc:#}");
        }
        fs::remove_file(root.join("logs/db.log")).unwrap();
        let (doc, _) = p.json(&["run", "api.a", "--json"], env);
        assert!(doc.to_string().contains("`logs/db.log` counts"), "{doc:#}");
        let service = service.replace("reads: []", "reads: []\n    writes: [logs/db.log]");
        common::write(root, ".fastgate/resources/db.yaml", &service);
        let (doc, out) = p.json(&["run", "api.a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
    });
}
