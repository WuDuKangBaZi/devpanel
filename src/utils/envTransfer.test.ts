import assert from "node:assert/strict";
import test from "node:test";
import { formatEnvText, parseEnvText } from "./envParser.ts";

test("导出常用变量为可直接粘贴的 .env 文本，保留空值", () => {
  assert.equal(formatEnvText({ PORT: "8080", EMPTY: "" }), "PORT=8080\nEMPTY=");
});

test("导入导出往返保留特殊字符、Windows 路径、换行和长文本", () => {
  const env = {
    PATH: "C:\\new;D:\\bin;X=1",
    TITLE: '  前后空格 # "引号" \\ ',
    OPTIONS: "a=b;B=2",
    TEXT: "第一行\nSECOND=第二行\n末行",
    LONG: "abcdef".repeat(800),
  };
  assert.deepEqual(parseEnvText(formatEnvText(env)), Object.entries(env).map(
    ([key, value]) => ({ key, value })
  ));
});

test("禁止导出无法再导入的变量名", () => {
  assert.throws(() => formatEnvText({ "BAD=KEY": "value" }));
});
