import { LaunchQueue } from "./launchQueue.ts";
import { test } from "node:test";
import assert from "node:assert/strict";
import { dependencyPlan, runPlan, waitReady } from "./dependencyPlan.ts";

test("等待超时、取消、进程退出与轮次变化均不能放行", async () => {
  const errors = { timeout: "timeout", exited: "exit" };
  const c = new AbortController();
  let run = 0;
  await assert.rejects(waitReady(async () => ({ run: ++run, phase: run === 1 ? "waiting" : "ready" }), () => false, c.signal, 500, errors), /exit/);
  await assert.rejects(waitReady(async () => undefined, () => false, c.signal, 500, errors), /exit/);
  await assert.rejects(waitReady(async () => undefined, () => true, c.signal, 10, errors), /timeout/);
  const done = waitReady(async () => ({ run, phase: "waiting" }), () => false, c.signal, 5000, errors);
  setTimeout(() => c.abort(), 5);
  await assert.rejects(done, /exit/);
});

test("配置替换取消等待中的启动，不打断已发起的进程", async () => {
  const queue = new LaunchQueue();
  let current: AbortSignal | undefined;
  const jobs = queue.run(["db","api"].map(sessionKey => ({ sessionKey })), () => true,
    async (_, signal) => { current = signal; }, 5000);
  queue.cancelWaiting(() => true);
  assert.deepEqual(await jobs, { started: 1, failed: 0, skipped: 1 });
  assert.equal(current?.aborted, false);
});

const edges = { api: ["db"], web: ["api", "db"], admin: ["db"] };
const keys = ["web", "api", "db", "admin"];
const plan = () => dependencyPlan(keys, edges);
test("拒绝循环和缺失，启动前完成整图校验", () => {
  assert.throws(() => dependencyPlan(keys, { ...edges, db: ["web"] }), /cycle/);
  assert.throws(() => dependencyPlan(keys, { ...edges, db: ["missing"] }), /missing/);
});
test("数据库 TCP → API HTTP → 前端，共享已运行数据库只等一次", async () => {
  const seen: string[] = [];
  const result = await runPlan(plan(), async key => {
    if (key !== "db") seen.push("start " + key);
    await new Promise(r => setTimeout(r, 2));
    seen.push("ready " + key);
    return key !== "db";
  }, false, new AbortController().signal);
  assert.deepEqual(result, { started: 3, skipped: 1, failed: 0 });
  assert.ok(seen.indexOf("start api") > seen.indexOf("ready db"));
  assert.ok(seen.indexOf("start web") > seen.indexOf("ready api"));
  assert.equal(seen.filter(x => x === "ready db").length, 1);
});
test("超时阻断下游，独立分支可继续，停止取消后续启动", async () => {
  for (const cancel of [false, true]) {
    const controller = new AbortController();
    const seen: string[] = [];
    const result = await runPlan(plan(), async key => {
      seen.push(key);
      if (cancel) controller.abort();
      if (key === "api") throw Error("timeout");
      return true;
    }, true, controller.signal);
    assert.deepEqual(seen.sort(), cancel ? ["db"] : ["admin","api","db"]);
    assert.equal(result.failed, cancel ? 0 : 1);
  }
});
