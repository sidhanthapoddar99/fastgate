use super::*;

fn smoke_step(targets: &[&str]) {
    let guard = Service::new(|_| {
        let mut config = String::from("[step.service]\ncommand = ['sh', 'setup.sh']\n");
        for name in targets {
            config.push_str(&format!(
                "[target.{name}]\nrunner = 'command'\nneeds = ['service']\ncommand = ['true']\n"
            ));
        }
        config
    });
    check_step(&guard, targets);
}

fn check_step(guard: &Service, targets: &[&str]) {
    guard.write("settings", "GOFLAGS=-p=2 -tags=integration\n");
    let (first, code) = guard.check(targets);
    assert_eq!(code, 0, "{first}");
    guard.write("image", "bad");
    let (second, code) = guard.check(targets);
    assert_eq!(code, 3, "{second}");
    assert_eq!(second["steps"][0]["passed"], false, "{second}");
    assert!(second.to_string().contains("FG6025"), "{second}");
    assert_eq!(guard.probes(), 2);
}

#[test]
fn guard_defaults_cover_a_step_script() {
    smoke_step(&["one"]);
}

#[test]
fn guard_defaults_cover_shared_preparation() {
    smoke_step(&["one", "two"]);
}

#[test]
fn guard_defaults_cover_a_parent_step() {
    let guard = Service::new(|_| {
        r#"
[step.service]
command = ["sh", "setup.sh"]
[target.all]
runner = "parts"
parts = ["leaf"]
needs = ["service"]
[target.leaf]
runner = "command"
selection = "opt-in"
command = ["true"]
"#
        .into()
    });
    check_step(&guard, &["all"]);
}
