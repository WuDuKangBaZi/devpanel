import type { RetryPolicy } from "../types/project";

export interface RetryState {
  phase: "waiting" | "attempt" | "open";
  attempt: number;
  reason: string;
  delay: number;
}

export class RetryQueue {
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  private states = new Map<string, RetryState>();
  private render: (value: Record<string, RetryState>) => void;

  constructor(render: (value: Record<string, RetryState>) => void) { this.render = render; }

  get(key: string) { return this.states.get(key); }

  cancel(matches: (key: string) => boolean = () => true) {
    let changed = false;
    for (const key of this.states.keys()) {
      if (!matches(key)) continue;
      clearTimeout(this.timers.get(key));
      this.timers.delete(key);
      this.states.delete(key);
      changed = true;
    }
    if (changed) this.render(Object.fromEntries(this.states));
  }

  fail(key: string, policy: RetryPolicy, reason: string, start: () => Promise<void>) {
    const previous = this.get(key);
    if (!policy.limit || this.timers.has(key) || previous?.phase === "open") return;
    const count = previous?.attempt ?? 0;
    const exhausted = count >= policy.limit;
    const state: RetryState = {
      attempt: exhausted ? count : count + 1, reason,
      delay: Math.min(policy.delayMs * 2 ** count, 60000),
      phase: exhausted ? "open" : "waiting",
    };
    this.states.set(key, state);
    this.render(Object.fromEntries(this.states));
    if (exhausted) return;
    this.timers.set(key, setTimeout(async () => {
      this.timers.delete(key);
      if (this.get(key) !== state) return;
      const running: RetryState = { ...state, phase: "attempt" };
      this.states.set(key, running);
      this.render(Object.fromEntries(this.states));
      try {
        await start();
      } catch (error) {
        // 旧请求返回时，手动停止或更新的退出事件优先。
        if (this.get(key) === running) this.fail(key, policy, String(error), start);
      }
    }, state.delay));
  }
}
