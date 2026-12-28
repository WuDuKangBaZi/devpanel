export class LaunchQueue {
  private executing = new Set<string>();
  private pending = new Map<string, AbortController>();

  cancel(matches: (key: string) => boolean = () => true) {
    for (const [key, controller] of this.pending) {
      if (matches(key)) controller.abort();
    }
  }

  cancelWaiting(matches: (key: string) => boolean) {
    this.cancel(key => !this.executing.has(key) && matches(key));
  }

  async run<T extends { sessionKey: string }>(
    targets: T[],
    ready: (key: string) => boolean,
    start: (target: T, signal: AbortSignal) => Promise<void>,
    delayMs?: number
  ) {
    const counts = { started: 0, failed: 0, skipped: 0 };
    // 第一处 await 之前预留全部目标，覆盖并发批次和顺序启动的等待期。
    const jobs = targets.flatMap(target => {
      const key = target.sessionKey;
      if (this.pending.has(key) || !ready(key)) {
        counts.skipped++;
        return [];
      }
      const controller = new AbortController();
      this.pending.set(key, controller);
      return [{ target, controller }];
    });

    const execute = async ({ target, controller }: typeof jobs[number], index: number) => {
      const { signal } = controller;
      const key = target.sessionKey;
      try {
        if (index && delayMs && !signal.aborted) {
          await new Promise<void>(resolve => {
            const finish = () => {
              clearTimeout(timer);
              signal.removeEventListener("abort", finish);
              resolve();
            };
            const timer = setTimeout(finish, delayMs);
            signal.addEventListener("abort", finish, { once: true });
          });
        }
        if (signal.aborted || !ready(key)) {
          counts.skipped++;
          return;
        }
        this.executing.add(key);
        await start(target, signal);
        if (signal.aborted) counts.skipped++;
        else counts.started++;
      } catch {
        if (signal.aborted) counts.skipped++;
        else counts.failed++;
      } finally {
        this.executing.delete(key);
        this.pending.delete(key);
      }
    };
    if (delayMs === undefined) await Promise.all(jobs.map(execute));
    else for (const [index, job] of jobs.entries()) await execute(job, index);
    return counts;
  }
}
