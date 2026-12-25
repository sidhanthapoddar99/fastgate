//! tsc refuses to go without its state for a project with `composite`, and leaves none beside it.

use super::*;
use std::path::Path;

/// It ends as tsc does, and leaves the state where it is told to.
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
printf '%s\n' "$*" >> calls.log
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *"--incremental false"*)
  echo 'tsconfig.checked.json(1,2): error TS6379: Composite projects may not disable incremental compilation.'
  echo "$PWD/a.ts"
  exit 1 ;;
esac
file=tsconfig.checked.tsbuildinfo
for word in "$@"; do [ "$last" = --tsBuildInfoFile ] && file=$word; last=$word; done
echo state > "$file"
echo "$PWD/a.ts"
"#;

#[test]
fn a_composite_project_gets_a_state_file_that_goes_away() {
    let composite = r#"{"compilerOptions":{"composite":true}}"#;
    for (own, base, passes) in [
        (composite, "{}", true),
        (r#"{"extends":"../shared.json"}"#, composite, true),
        // A stand-in for a project that has no need of it: its words stay as they were.
        ("{}", "{}", false),
    ] {
        let (mut p, unit) = project();
        p.set("fake.sh", TSC);
        p.set("tsconfig.checked.json", own);
        p.put("shared.json", base);
        let result = p.run(&unit);
        let wanted = if passes {
            Status::Passed
        } else {
            Status::Failed
        };
        assert_eq!(result.status(), wanted, "{own}: {:?}", result.problems());
        let calls = p.calls();
        let words = calls.split_whitespace().collect::<Vec<_>>();
        let states = words
            .windows(2)
            .filter(|pair| pair[0] == "--tsBuildInfoFile");
        let states: Vec<&str> = states.map(|pair| pair[1]).collect();
        assert_eq!(states.is_empty(), !passes, "{calls}");
        assert!(
            states.iter().all(|file| !Path::new(file).exists()),
            "{calls}"
        );
        assert!(!p.root().join("app/tsconfig.checked.tsbuildinfo").exists());
    }
}
