import { readFile } from "node:fs/promises";

const STATE_WAIT_MS = 60_000;
// A held child can span several readiness checks before the test releases it.
export const CHILD_HANG_LIMIT = "4m";
export const TEST_HANG_LIMIT_MS = 5 * 60_000;

type ChildResult = { code: number; out: string; err: string };

export async function readMarker(path: string) {
  try {
    return await readFile(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

export async function waitFor<T>(
  read: () => Promise<T | undefined>,
  what: string,
  producer?: Promise<ChildResult>,
): Promise<T> {
  let exited: ChildResult | { error: unknown } | undefined;
  void producer?.then(result => { exited = result; }, error => { exited = { error }; });
  const deadline = performance.now() + STATE_WAIT_MS;
  for (;;) {
    const value = await read();
    if (value !== undefined) return value;
    if (exited) {
      if ("error" in exited) throw exited.error;
      throw new Error(`child exited ${exited.code} while waiting for ${what}\n${exited.out}${exited.err}`);
    }
    if (performance.now() >= deadline) throw new Error(`timed out waiting for ${what}`);
    await Bun.sleep(25);
  }
}

export function waitForMarker(path: string, producer?: Promise<ChildResult>) {
  return waitFor(() => readMarker(path), path, producer);
}
