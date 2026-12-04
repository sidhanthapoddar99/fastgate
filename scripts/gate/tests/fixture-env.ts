export function fixtureEnv() {
  const env = { ...process.env };
  // A fixture starts its own invocation. The enclosing resource scope still
  // contains it, but its routing must use the fixture's own locks and state.
  for (const key of [
    "GATE_NATIVE", "GATE_REUSE", "FG_CTL_NATIVE_TRIAL_PIN", "FG_CTL_NATIVE_TRIAL_WIDTH", "FG_CTL_NATIVE_TRIAL_MEMORY",
    "CTL_MERGE", "GATE_LID", "FG_CTL_LEGACY", "FG_CTL_MODE_FD", "FG_CTL_QUEUE_SESSION", "FG_CTL_REQUEST_BUILD_JOBS",
    "FASTGATE_LEASE", "FASTGATE_LEASE_THREADS", "FASTGATE_LEASE_MEMORY", "FASTGATE_LEASE_SLOTS",
  ]) delete env[key];
  for (const key of Object.keys(env)) {
    if (key.startsWith("FG_LANDING_")) delete env[key];
  }
  return env;
}
import { cp } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const bounds = Bun.spawnSync([
  "bash", "-c", 'source "$1" && fg_queue_activation_bounds', "fixture",
  fileURLToPath(new URL("../_queue-slots.sh", import.meta.url)),
]);
const commits = bounds.stdout.toString().trim().split(" ");
if (bounds.exitCode !== 0 || commits.length !== 2 || !commits.every(commit => /^[a-f0-9]{40}$/.test(commit))) {
  throw new Error("could not read the CTL queue and fence commits");
}
export const [firstQueuedCommit, activationFence] = commits;

export function fixtureGit(cwd: string, ...args: string[]) {
  const result = Bun.spawnSync(["git", "-c", "core.hooksPath=/dev/null", ...args], { cwd });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
}

export async function fixtureCheckout(root: string, dest: string) {
  fixtureGit(root, "clone", "--quiet", "--shared", "--no-checkout", "--no-tags", root, dest);
  fixtureGit(dest, "reset", "--quiet", "--hard", activationFence);
  for (const name of ["ctl", "scripts", ".mise.toml"]) {
    await cp(join(root, name), join(dest, name), { recursive: true });
  }
  return dest;
}
