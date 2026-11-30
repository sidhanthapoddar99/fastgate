use super::*;
use crate::{InputKind, Observation, Presence, ProtectedView, Provider, ViewPin, ViewStamp};
use fast_gate_home::{Home, Located, ProjectId, Source};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

struct Mount(ProtectedView);

impl Mount {
    fn at(path: &Path) -> Self {
        Self(
            ProtectedView::entered(
                path,
                ViewStamp {
                    manifest: [1; 32],
                    policy: [2; 32],
                    logical_root: "/source".into(),
                },
                [3; 32],
                "lane".into(),
                1,
            )
            .unwrap(),
        )
    }
}

impl Provider for Mount {
    fn pin(&self, _: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable> {
        Ok(Box::new(self))
    }
}

impl ViewPin for &Mount {
    fn entered(&self) -> &ProtectedView {
        &self.0
    }

    fn recheck_grant(&self, deadline: Instant) -> Result<(), Unkeyable> {
        self.0.recheck_before(deadline)
    }
}

struct RecipeFixture {
    environment: BTreeMap<OsString, OsString>,
    args: Vec<OsString>,
    checkout: PathBuf,
}

impl RecipeFixture {
    fn at(checkout: PathBuf) -> Self {
        let environment = BTreeMap::from([
            ("CARGO_MANIFEST_DIR".into(), checkout.as_os_str().to_owned()),
            (
                "CARGO_TARGET_DIR".into(),
                checkout.join("target").into_os_string(),
            ),
            (
                "OUT_DIR".into(),
                checkout.join("target/out").into_os_string(),
            ),
            (
                "PATH".into(),
                std::env::join_paths([checkout.join("bin"), PathBuf::from("/usr/bin")]).unwrap(),
            ),
        ]);
        let args = vec![checkout.join("input").into_os_string()];
        Self {
            checkout,
            environment,
            args,
        }
    }

    fn key<'a>(&'a self, context: &'a Context<'a>, cache: &Cache) -> RecipeKey<'a> {
        let (key, argv) = CommandRecipe {
            context,
            helper: Path::new("/helper"),
            program: Path::new("command"),
            args: &self.args,
            machine: None,
            native_policy: None,
            mount_policy: None,
            checkout: Some(&self.checkout),
            path_arguments: &[0],
        }
        .key_for(Path::new("/source"), cache)
        .unwrap();
        assert_eq!(argv, ["/source/input"]);
        assert_eq!(
            key.context().environment[&OsString::from("OUT_DIR")],
            "/source/target/out"
        );
        key
    }
}

#[test]
#[ignore = "requires two real read-only checkout mounts"]
fn a_candidate_input_set_travels_between_slots_and_still_checks_the_bytes() {
    let mounts = PathBuf::from(std::env::var_os("FAST_GATE_TEST_CACHE_VIEWS").unwrap());
    let home = Home::open(&Located {
        path: mounts.join("home"),
        source: Source::Variable,
    })
    .unwrap();
    let cache = Cache::open(&home, &ProjectId::explicit("portable").unwrap()).unwrap();
    let input = Input {
        path: "input".into(),
        kind: InputKind::Content,
    };
    let listing = Input {
        path: ".".into(),
        kind: InputKind::Directory,
    };
    let paths = BTreeSet::from([input.clone()]);
    let none = BTreeSet::new();
    let additional = BTreeSet::from([Input {
        path: "hidden".into(),
        kind: InputKind::Content,
    }]);
    let now = SystemTime::now() + Duration::from_secs(3);
    let deadline = Instant::now() + Duration::from_secs(15);
    let first = identity("slot-a");
    let a = RecipeFixture::at(mounts.join("stable"));
    let a_context = context(&a);
    let source = Mount::at(&a.checkout);
    let unprojected = Prepared::start(
        &source,
        &first,
        &a_context,
        &BTreeSet::from([listing]),
        cache.keys(),
        now,
    )
    .err()
    .expect("a plain read-only view cannot attest a raw listing");
    assert!(unprojected.0.contains("stable projection"));
    let ready = Prepared::prepare(
        &source,
        &first,
        a.key(&a_context, &cache),
        Reads::Explicit(&paths),
        cache.keys(),
        (now, deadline),
    )
    .unwrap();
    let after = ready.again(now, deadline).unwrap();
    let candidate = Candidate::stage_checked(
        ready.before,
        after,
        &first,
        &[Observation {
            input,
            presence: Presence::Present,
        }],
    )
    .unwrap()
    .bind(&cache)
    .remember(ready.selector, paths);
    cache.publish(candidate, now).unwrap();
    for (slot, required, expected_hit) in [
        ("second", &none, true),
        ("changed", &none, false),
        ("second", &additional, false),
    ] {
        let later = identity(slot);
        let b = RecipeFixture::at(mounts.join(slot));
        let b_context = context(&b);
        let view = Mount::at(&b.checkout);
        assert_ne!(source.0.binding(), view.0.binding());
        let mut ready = Prepared::prepare(
            &view,
            &later,
            b.key(&b_context, &cache),
            Reads::Previous(required, &cache),
            cache.keys(),
            (now, deadline),
        )
        .unwrap();
        assert_eq!(
            matches!(ready.lookup(&cache, now, true).unwrap(), Lookup::Hit(pass) if pass.run_id == first.run_id),
            expected_hit
        );
        if expected_hit {
            refuse_held_result(&mut ready, &cache, now);
        }
    }
}

fn refuse_held_result(ready: &mut Prepared<'_>, cache: &Cache, now: SystemTime) {
    let began = Instant::now();
    ready.deadline = began + Duration::from_millis(700);
    let (entered, release) = crate::store::held::hold_receipt();
    let error = ready.credit_hit(cache, now, true).unwrap_err();
    entered
        .try_recv()
        .expect("the strong receipt reader stalled");
    release.send(()).unwrap();
    assert!(
        error
            .0
            .contains("cache entry could not be read before the deadline"),
        "{error:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(2));
}

fn identity(run_id: &str) -> RunIdentity {
    RunIdentity {
        run_id: run_id.into(),
        target: "fixture".into(),
        lane: "whole".into(),
    }
}

fn context(fixture: &RecipeFixture) -> Context<'_> {
    static IDENTITIES: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    Context {
        unit: "fixture",
        lane: "whole",
        config: b"same settings",
        fast_gate_binary: [5; 32],
        toolchain: &IDENTITIES,
        derived: &IDENTITIES,
        environment: &fixture.environment,
    }
}
