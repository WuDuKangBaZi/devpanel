import { test } from "node:test";
import assert from "node:assert/strict";
import { LaunchQueue } from "./launchQueue.ts";

const targets = ["a", "b"].map(sessionKey => ({ sessionKey }));

test("并发失败和部分失败只统计实际成功", async () => {
  for (const failed of [1, 2]) {
    const queue = new LaunchQueue();
    const result = await queue.run(targets, () => true, async ({sessionKey}) => {
      if (failed === 2 || sessionKey === "b") throw Error();
    });
    assert.deepEqual(result, { started: 2 - failed, failed, skipped: 0 });
  }
});

test("项目和绑定同时自启动时同步占位去重", async () => {
  const queue = new LaunchQueue();
  let calls = 0;
  const run = () => queue.run(targets, () => true, async () => { calls++; });
  const [, second] = await Promise.all([run(), run()]);
  assert.equal(calls, 2);
  assert.equal(second.skipped, 2);
});

for (const all of [true, false]) {
  test(all ? "全部停止取消延迟" : "绑定停止取消延迟", async () => {
    const queue = new LaunchQueue();
    const calls: string[] = [];
    const done = queue.run(targets, () => true, async t => { calls.push(t.sessionKey); }, 5000);
    await new Promise(resolve => setTimeout(resolve, 5));
    queue.cancel(all ? undefined : id => id === "b");
    assert.deepEqual(await done, { started: 1, failed: 0, skipped: 1 });
    assert.deepEqual(calls, ["a"]);
  });
}
