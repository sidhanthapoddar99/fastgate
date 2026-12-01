export function fixtureEnv() {
  const env = { ...process.env };
  // A fixture starts its own invocation. The enclosing resource scope still
  // contains it, but its routing must use the fixture's own locks and state.
  for (const key of [
    "GATE_LID", "FG_CTL_LEGACY", "FG_CTL_MODE_FD", "FG_CTL_QUEUE_SESSION", "FG_CTL_REQUEST_BUILD_JOBS",
    "FASTGATE_LEASE", "FASTGATE_LEASE_THREADS", "FASTGATE_LEASE_MEMORY", "FASTGATE_LEASE_SLOTS",
  ]) delete env[key];
  return env;
}
