import assert from "node:assert/strict";
import test from "node:test";
import { attachStream } from "./terminalStream.ts";
import { LogBuffer } from "./logBuffer.ts";
import { scopedKey, localKey, scopedRecord } from "./workspace.ts";
import { RetryQueue } from "./retryQueue.ts";

test("ConPTY 调整尺寸重绘不重复记入历史，保留新行和正常重复输出", () => {
  const logs = new LogBuffer();
  const send = (data: string, at: number) => logs.append("api", new TextEncoder().encode(data), at);
  send("START\r\nREADY\r\n", 1);
  send("\x1b[?25l\x1b[8;21;107t\x1b[HSTART\x1b[K\r\nREA", 2);
  send("DY\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[3;1H\x1b[?25h", 3);
  send("\x1b[?25l\x1b[HSTART\x1b[K\r\nREADY\x1b[K\r\nNEW\x1b[K\r\n\x1b[4;1H\x1b[?25h", 4);
  send("READY\r\nREADY\r\n", 5);
  assert.deepEqual(logs.lines().map(row => [row.at, row.text]),
    [[1, "START"], [1, "READY"], [4, "NEW"], [5, "READY"], [5, "READY"]]);
});

test("带时间的历史与实时重叠只出现一次，关闭视图解除订阅", async () => {
  const logs = new LogBuffer();
  const data = new TextEncoder().encode("one\ntwo\n");
  let active = 0;
  const close = attachStream({ current: 0 }, cb => {
    active++;
    cb({ bytes: data.slice(4), seq: 8, at: 999 });
    return () => { active--; };
  }, async () => ({ bytes: data, seq: 8, marks: [[4,100],[8,200]] }),
  (bytes, at) => logs.append("x",bytes,at), () => logs.remove("x"), true);
  await new Promise(r => setTimeout(r, 0));
  assert.deepEqual(logs.lines().map(x=>[x.at,x.text]), [[100,"one"],[200,"two"]]);
  close();
  assert.equal(active,0);
});

test("空间重名会话不串流，默认空间保留原键", () => {
  const keys = ["default", "a", "aa"].map(w => scopedKey(w, "api::dev"));
  assert.equal(keys[0], "api::dev");
  for (const [i, space] of ["default", "a", "aa"].entries()) {
    assert.deepEqual(scopedRecord(space, Object.fromEntries(keys.map((k,j) => [k,j]))), { "api::dev": i });
    assert.equal(localKey(space, keys[(i+1)%3]), null);
  }
});

test("按分块时间稳定合并，保留独立解码和行尾，截断最早行", () => {
  const logs = new LogBuffer(3);
  const text = new TextEncoder().encode("中文\n");
  logs.append("a", text.subarray(0,2), 1);
  logs.append("b", new TextEncoder().encode("last\n"), 5);
  logs.append("a", text.subarray(2), 2);
  logs.append("a", new TextEncoder().encode("x\ny\n"), 3);
  assert.deepEqual(logs.lines().map(x => x.text), ["x","y","last"]);
  assert.equal(logs.dropped, 1);
  logs.remove("a");
  assert.deepEqual(logs.lines().map(x => x.source), ["b"]);
});

test("跨块 UTF-8、颜色码及部分行按来源隔离", () => {
  const logs = new LogBuffer();
  const bytes = new TextEncoder().encode("\x1b[32m中文\x1b[0m");
  logs.append("a", bytes.subarray(0,7), 100);
  logs.append("b", new TextEncoder().encode("ok"), 100);
  logs.append("a", bytes.subarray(7), 101);
  assert.deepEqual(logs.lines().map(x=>x.text), ["ok","中文"]);
});

test("已取消的重试请求迟到不会重新排队", async () => {
  const queue = new RetryQueue(() => {});
  let calls = 0;
  let reject: () => void = () => {};
  queue.fail("api", { limit: 3, delayMs: 1 }, "exit", () => {
    calls++;
    return new Promise((_, fail) => { reject = () => fail(Error()); });
  });
  await new Promise(r=>setTimeout(r,10));
  queue.cancel();
  reject();
  await new Promise(r=>setTimeout(r,10));
  assert.equal(calls, 1);
  assert.equal(queue.get("api"), undefined);
});

test("退避、熔断、手动恢复与全部停止", async () => {
  const fired: string[] = [];
  const queue = new RetryQueue(() => {});
  const policy = { limit: 2, delayMs: 5 };
  const fail = (id: string) => queue.fail(id, policy, "exit 1", async () => { fired.push(id); });
  fail("a"); fail("a");
  await new Promise(r=>setTimeout(r,15));
  fail("a");
  assert.equal(queue.get("a")?.delay, 10);
  await new Promise(r=>setTimeout(r,20));
  fail("a");
  assert.equal(queue.get("a")?.phase, "open");
  queue.cancel(k=>k==="a");
  fail("a"); fail("b");
  assert.equal(queue.get("a")?.attempt, 1);
  queue.cancel();
  await new Promise(r=>setTimeout(r,15));
  assert.deepEqual(fired,["a","a"]);
});
