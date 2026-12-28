export function memoryPeriod(
  visible: boolean, paused: boolean, panel: boolean, interval: number, active: boolean
) {
  if (!visible || paused) return 0;
  return panel ? interval : active ? 5000 : 20000;
}

export class MemoryPoller {
  private busy = false;
  private pending?: () => void;

  async refresh(load: () => Promise<void>) {
    if (this.busy) return;
    this.busy = true;
    try {
      await load();
    } finally {
      this.busy = false;
      const next = this.pending;
      this.pending = undefined;
      next?.();
    }
  }

  watch(period: number, load: () => Promise<void>) {
    if (!period) return;
    const tick = () => void this.refresh(load);
    // 普通轮询不排队，恢复显示或切换面板时最多补一次最新请求。
    if (this.busy) this.pending = tick;
    else tick();
    const timer = setInterval(tick, period);
    return () => {
      clearInterval(timer);
      if (this.pending === tick) this.pending = undefined;
    };
  }
}
