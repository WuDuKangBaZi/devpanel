import assert from "node:assert/strict";
import { test } from "node:test";
import { attachStream, recentTerminals } from "./terminalStream.ts";

const chunk = (seq: number, text: string) => ({ seq, bytes: new TextEncoder().encode(text) });
const tick = () => new Promise(resolve => setTimeout(resolve, 0));

test("20 个会话仅按访问挂载，隐藏不新增，最多四个", () => {
  const keys = new Set(Array.from({length:20}, (_, i) => String(i)));
  let cache = recentTerminals([], keys, "0");
  assert.equal(cache.length, 1);
  for (const id of keys) cache = recentTerminals(cache, keys, id);
  assert.deepEqual(cache, ["16","17","18","19"]);
  keys.delete("18");
  assert.deepEqual(recentTerminals(cache, keys, null), ["16","17","19"]);
});

function simulate(fetch: () => Promise<ReturnType<typeof chunk>>, seq = 0) {
  let output = "";
  let listener: (data: ReturnType<typeof chunk>) => void = () => {};
  const cursor = { current: seq };
  const close = attachStream(cursor, cb => {
    listener = cb;
    return () => { listener = () => {}; };
  }, fetch, bytes => { output += new TextDecoder().decode(bytes); }, () => { output = "|"; });
  return { close, cursor, send: (n: number, text: string) => listener(chunk(n, text)), output: () => output };
}

test("恢复时只补缺失的字节，实时与历史重叠不重放", async () => {
  const s = simulate(async () => chunk(6, "abcdef"), 2);
  s.send(8, "efgh");
  await tick();
  s.send(7, "g");
  assert.equal(s.output(), "cdefgh");
  s.close();
});

test("截断后重建，旧请求在切换后失效", async () => {
  const s = simulate(async () => chunk(30, "xyz"), 4);
  await tick();
  assert.equal(s.output(), "|xyz");
  s.close();
  const stale = simulate(async () => chunk(10, "old"));
  stale.close();
  await tick();
  assert.equal(stale.output(), "");
});

test("历史请求失败仍交付排队的实时输出", async () => {
  const s = simulate(async () => { throw Error(); });
  s.send(2, "ab");
  await tick();
  s.send(3, "c");
  assert.equal(s.output(), "abc");
  s.close();
});

test("失败时先显示实时内容，重试成功后补回缺口", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let output = "";
  let calls = 0;
  let send!: (data: ReturnType<typeof chunk>) => void;
  const close = attachStream({ current: 1 }, cb => {
    send = cb;
    return () => {};
  }, async since => {
    if (++calls === 1) throw Error();
    assert.equal(since, 0);
    return chunk(5, "abcde");
  }, bytes => { output += new TextDecoder().decode(bytes); }, () => { output = ""; });
  send(chunk(5, "de"));
  await Promise.resolve();
  assert.equal(output, "de");
  t.mock.timers.tick(1000);
  await Promise.resolve();
  assert.equal(output, "abcde");
  close();
});
