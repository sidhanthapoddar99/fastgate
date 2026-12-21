use super::*;

pub(super) fn age(p: &Project, root: &Path) {
    let generation = &entries(root, "build")[0];
    let folder = p.home.path().join(".fastgate/resources").join(generation);
    fs::File::open(folder)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
}

#[test]
fn warm_idle_generation_is_released_on_the_next_admission() {
    warm(SERVICE, |p, root, _, env| {
        run(p, RUN, env);
        age(p, root);
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        assert_eq!(entries(root, "release").len(), 1);
        run(p, GC, env);
    });
}

#[test]
fn warm_idle_charge_makes_room_before_a_memory_wait() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let home = p.home.path().join(".fastgate");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("fastgate.toml"),
            "[resources]\ncontainer-memory='40GiB'",
        )
        .unwrap();
        run(p, RUN, &fixed);
        assert_eq!(entries(root, "build").len(), 1);
        run(
            p,
            &[
                "queue",
                "exec",
                "--json",
                "--no-wait",
                "--threads",
                "1",
                "--memory",
                "96GiB",
                "--",
                "true",
            ],
            &fixed,
        );
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}
