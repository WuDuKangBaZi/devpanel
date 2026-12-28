import { test } from "node:test";
import assert from "node:assert/strict";
import { memoryPeriod, MemoryPoller } from "./memoryPolling.ts";

test("面板周期、后台运行、空闲、隐藏与暂停", () => {
  for (const interval of [1000, 2000, 5000]) {
    assert.equal(memoryPeriod(true, false, true, interval, false), interval);
  }
  assert.equal(memoryPeriod(true, false, false, 1000, true), 5000);
  assert.equal(memoryPeriod(true, false, false, 1000, false), 20000);
  assert.equal(memoryPeriod(false, false, true, 1000, true), 0);
  assert.equal(memoryPeriod(true, true, true, 1000, true), 0);
});

test("隐藏和暂停清除定时器，恢复立即刷新，重叠请求合并", async t => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const poller = new MemoryPoller();
  let calls = 0;
  let release!: () => void;
  const load = () => new Promise<void>(resolve => { release = resolve; calls++; });
  const stop = poller.watch(5000, load);
  assert.equal(calls, 1);
  t.mock.timers.tick(10000);
  assert.equal(calls, 1);
  stop();
  release();
  await Promise.resolve();
  t.mock.timers.tick(50000);
  assert.equal(calls, 1);
  const close = poller.watch(1000, load);
  assert.equal(calls, 2);
  release();
  await Promise.resolve();
  t.mock.timers.tick(1000);
  assert.equal(calls, 3);
  close();
  release();
});
