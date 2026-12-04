import { resolve } from "node:path";
import { fixtureEnv } from "./fixture-env";

export const root = resolve(import.meta.dir, "../../..");

export async function bash(body: string, args: string[] = []) {
  const process = Bun.spawn(["bash", "-eu", "-c", body, "fixture", ...args], {
    cwd: root,
    env: fixtureEnv(),
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([
    new Response(process.stdout).text(),
    new Response(process.stderr).text(),
    process.exited,
  ]);
  return { stdout, stderr, code };
}
