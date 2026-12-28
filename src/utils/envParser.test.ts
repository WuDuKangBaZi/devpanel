import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { parseEnvText } from "./envParser.ts";

describe("parseEnvText", () => {
  it("parses standard multi-line .env text with comments, quotes, and export prefix", () => {
    const input = [
      "# database config",
      "",
      "PORT=3001",
      'export RUST_LOG="info"',
      "APP_TITLE='Dev Panel'",
      'QUOTED="hello \\"world\\" \\\\ test"',
    ].join("\n");

    assert.deepEqual(parseEnvText(input), [
      { key: "PORT", value: "3001" },
      { key: "RUST_LOG", value: "info" },
      { key: "APP_TITLE", value: "Dev Panel" },
      { key: "QUOTED", value: 'hello "world" \\ test' },
    ]);
  });

  it("parses single-line semicolon-separated env text", () => {
    assert.deepEqual(parseEnvText("A=1;B=2;C=3;"), [
      { key: "A", value: "1" },
      { key: "B", value: "2" },
      { key: "C", value: "3" },
    ]);

    assert.deepEqual(parseEnvText(" A = 1 ; export B=two ; C=3 "), [
      { key: "A", value: "1" },
      { key: "B", value: "two" },
      { key: "C", value: "3" },
    ]);
  });

  it("unescapes IntelliJ IDEA \\= and \\; sequences in unquoted values", () => {
    const input =
      "ROBOT_ACTOR_CREDENTIAL_KEY=eVSEjkD2Vy+DI999qjKqPFjbYRgy53qUdUCryOAFrQ0\\=;FOO=bar";
    assert.deepEqual(parseEnvText(input), [
      {
        key: "ROBOT_ACTOR_CREDENTIAL_KEY",
        value: "eVSEjkD2Vy+DI999qjKqPFjbYRgy53qUdUCryOAFrQ0=",
      },
      { key: "FOO", value: "bar" },
    ]);

    assert.deepEqual(parseEnvText("A=foo\\;bar=baz;B=2"), [
      { key: "A", value: "foo;bar=baz" },
      { key: "B", value: "2" },
    ]);
  });

  it("keeps semicolons inside single and double quotes intact", () => {
    assert.deepEqual(parseEnvText('A="x;B=2";C=\'y;D=3\';E=4'), [
      { key: "A", value: "x;B=2" },
      { key: "C", value: "y;D=3" },
      { key: "E", value: "4" },
    ]);
  });

  it("preserves unquoted Windows paths and multi-entry PATH values", () => {
    assert.deepEqual(
      parseEnvText("JAVA_HOME=C:\\Users\\Admin\\.jdks\\ms-17;PORT=9090"),
      [
        { key: "JAVA_HOME", value: "C:\\Users\\Admin\\.jdks\\ms-17" },
        { key: "PORT", value: "9090" },
      ]
    );

    assert.deepEqual(parseEnvText("PATH=C:\\bin;D:\\tools"), [
      { key: "PATH", value: "C:\\bin;D:\\tools" },
    ]);
  });

  it("does not treat unquoted apostrophes as quote delimiters", () => {
    assert.deepEqual(parseEnvText("MSG=it's ok;PORT=8080"), [
      { key: "MSG", value: "it's ok" },
      { key: "PORT", value: "8080" },
    ]);
  });

  it("handles mixed multi-line and semicolon entries as well as empty values", () => {
    const input = "A=;B=2\nC=3;D=4;\n# trailing comment";
    assert.deepEqual(parseEnvText(input), [
      { key: "A", value: "" },
      { key: "B", value: "2" },
      { key: "C", value: "3" },
      { key: "D", value: "4" },
    ]);
  });
});
