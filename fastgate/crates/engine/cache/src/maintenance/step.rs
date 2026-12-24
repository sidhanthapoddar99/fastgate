//! The steps in which a failure is written down, and in which a target gets its reuse back. A run can
//! be killed between any two of them, and no older pass may answer then.

/// Does the step `name`. In a test build, a test can hold the process right before it or right after
/// it, and kill it there.
pub(crate) fn step<T>(name: &str, step: impl FnOnce() -> T) -> T {
    hold("before", name);
    let done = step();
    hold("after", name);
    done
}

/// While a file such as `before mark` lies in the folder `held-steps` of the test's runtime folder, the
/// first process that comes there calls the file `held` and goes no further.
#[cfg(feature = "test-steps")]
fn hold(when: &str, name: &str) {
    let Some(runtime) = std::env::var_os("FG_TEST_RUNTIME") else {
        return;
    };
    let folder = std::path::Path::new(&runtime).join("held-steps");
    let asked = folder.join(format!("{when} {name}"));
    if std::fs::rename(asked, folder.join("held")).is_ok() {
        loop {
            std::thread::park();
        }
    }
}

#[cfg(not(feature = "test-steps"))]
fn hold(_: &str, _: &str) {}
