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
import { cp } from "node:fs/promises";
import { join } from "node:path";

export const interlock = "3d134f909c9183fa4fdc2adbee7fa1eb3d4adbbf";

export function fixtureGit(cwd: string, ...args: string[]) {
  const result = Bun.spawnSync(["git", "-c", "core.hooksPath=/dev/null", ...args], { cwd });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
}

export async function fixtureCheckout(root: string, dest: string) {
  fixtureGit(root, "clone", "--quiet", "--shared", "--no-checkout", "--no-tags", root, dest);
  fixtureGit(dest, "reset", "--quiet", "--hard", interlock);
  for (const name of ["ctl", "scripts", ".mise.toml"]) {
    await cp(join(root, name), join(dest, name), { recursive: true });
  }
  return dest;
}
