use crate::config::form::keys::resource::Resource;
use crate::config::form::testing::read;
use crate::config::migrate::form::new_form;
use std::path::Path;

/// The command that fills a schema stands in the file by its name. Behind a word of the script
/// nobody could see what it starts, and then every file of the project counts for the service.
#[test]
fn the_command_of_each_schema_stands_in_the_file_with_its_address() {
    let folder = tempfile::tempdir().unwrap();
    let old = "[database.d]\nimage = \"postgres:19.0\"\nschemas = [\"app\", \"log\"]\n\
               inputs = [\"m.sql\"]\nbuild-template = [\"sh\", \"fill.sh\", \"{schema}\"]\n\
               build-env = { TO = \"{url}\", MODE = \"test\" }\n";
    let suite = "paths = [\"**\"]\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n\
                 database = \"d\"\n";
    std::fs::create_dir_all(folder.path().join(".fastgate/boundaries")).unwrap();
    for (name, text) in [
        ("fastgate.toml", old),
        (".fastgate/boundaries/all.toml", suite),
        ("m.sql", ""),
        ("fill.sh", ""),
    ] {
        std::fs::write(folder.path().join(name), text).unwrap();
    }
    let form = new_form(folder.path(), "0.9.0").unwrap_or_else(|why| panic!("{why:?}"));
    let file = &form.files[Path::new(".fastgate/resources/database.yaml")];
    read::<Resource>(file);
    for schema in ["app", "log"] {
        let to = format!("{{DATABASE_URL}}?options=-c%20search_path%3D{schema}");
        let make = format!("- [sh, .fastgate/scripts/pg.sh, schema, {schema}]\n");
        let fill = format!("- [env, \"DATABASE_URL={to}\", \"TO={to}\", sh, fill.sh, {schema}]\n");
        let (_, after) = file.split_once(&make).expect(file);
        assert!(after.trim_start().starts_with(&fill), "{fill}{file}");
    }
    assert!(file.contains("MODE: test"), "{file}");
}
