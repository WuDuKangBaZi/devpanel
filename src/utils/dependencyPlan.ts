import type { Readiness } from "../types/project";

export function dependencyPlan(keys: string[], edges: Record<string, string[]>) {
  const pending = new Map(keys.map(k => [k, Object.prototype.hasOwnProperty.call(edges, k) ? edges[k] : []]));
  for (const [key, deps] of Object.entries(edges)) {
    for (const id of [key, ...deps]) if (!pending.has(id)) throw Error("missing " + id);
  }
  const waves: string[][] = [];
  while (pending.size) {
    const wave = [...pending].filter(([, deps]) => deps.every(d => !pending.has(d))).map(([k]) => k);
    if (!wave.length) throw Error("cycle " + [...pending.keys()].join(", "));
    waves.push(wave);
    wave.forEach(k => pending.delete(k));
  }
  return { waves, edges };
}

export async function runPlan(
  { waves, edges }: ReturnType<typeof dependencyPlan>,
  launch: (key: string, deps: string[]) => Promise<boolean>,
  independent: boolean,
  signal: AbortSignal
) {
  const counts = { started: 0, skipped: 0, failed: 0 };
  const passed = new Set<string>();
  for (const wave of waves) {
    const halt = !independent && counts.failed > 0;
    await Promise.all(wave.map(async key => {
      const deps = Object.prototype.hasOwnProperty.call(edges, key) ? edges[key] : [];
      if (halt || signal.aborted || deps.some(k => !passed.has(k))) {
        counts.skipped++;
        return;
      }
      try {
        const started = await launch(key, deps);
        if (!signal.aborted) passed.add(key);
        if (started && !signal.aborted) counts.started++;
        else counts.skipped++;
      } catch {
        if (signal.aborted) counts.skipped++;
        else counts.failed++;
      }
    }));
  }
  return counts;
}

export async function waitReady(
  read: () => Promise<Readiness | undefined>, starting: () => boolean,
  signal: AbortSignal, ms: number, errors: { timeout: string; exited: string }
) {
  const end = Date.now() + ms;
  let run: number | undefined;
  while (!signal.aborted) {
    const state = await read();
    if (signal.aborted) break;
    if (state && run !== undefined && state.run !== run) throw Error(errors.exited);
    if (!state && (!starting() || run !== undefined)) throw Error(errors.exited);
    if (state?.phase === "timeout" || Date.now() >= end) throw Error([errors.timeout, state?.reason].filter(Boolean).join(" · "));
    if (state?.phase === "ready") return state.run;
    if (state) run = state.run;
    await new Promise<void>(resolve => {
      const done = () => {
        clearTimeout(timer);
        signal.removeEventListener("abort", done);
        resolve();
      };
      const timer = setTimeout(done, Math.min(150, end - Date.now()));
      signal.addEventListener("abort", done, { once: true });
    });
  }
  throw Error(errors.exited);
}
