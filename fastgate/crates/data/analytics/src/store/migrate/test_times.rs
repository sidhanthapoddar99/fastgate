//! Step 28 keeps where the time of a target's tests went, where its runner says so: the test that
//! ended last and how long it ran after every other one had ended, and what setup and tests took,
//! each added up over all tests. NULL: nobody recorded it, or the runner does not say it.

pub(super) const TEST_TIMES: &str = "
ALTER TABLE target_run ADD COLUMN last_case TEXT;
ALTER TABLE target_run ADD COLUMN last_alone_ns INTEGER;
ALTER TABLE target_run ADD COLUMN setup_ns INTEGER;
ALTER TABLE target_run ADD COLUMN setup_tests_ns INTEGER;
ALTER TABLE target_run ADD COLUMN setup_most TEXT;
ALTER TABLE target_run ADD COLUMN setup_most_ns INTEGER;
ALTER TABLE target_run ADD COLUMN setup_most_times INTEGER;
";
