import assert from "node:assert/strict";
import test from "node:test";
import { inspect } from "node:util";
import { KayCue, KayCueConfigError, KqlError } from "../src/index.js";

const kaycue = new KayCue({
  tables: {
    Events: {
      source: ["app", "events"],
      columns: { tenant: "long", id: "long", name: "string", ts: "datetime", v: "real", ok: "bool" },
    },
    Secrets: { columns: { key: "string" } },
  },
});
const access = { Events: { where: { tenant: 42 }, hide: ["tenant"] } };
const user = kaycue.forUser({ tables: access });

test("compiles a query", () => {
  const out = user.compile("Events | where id == 9007199254740993 and v > 1.5 and ok == true | project id", "postgres");
  assert.match(out.sql, /^SELECT c1 AS "id" FROM .*"app"\."events".*\$4/);
  assert.deepEqual(out.params, [42n, 9007199254740993n, 1.5, true]);
  assert.deepEqual(out.columns, [{ name: "id", type: "long" }]);
  assert.match(user.compile("Events", "mysql").sql, /`app`\.`events`.*\?/);
  // SQLite drivers cannot bind a boolean, so it becomes an integer.
  assert.deepEqual(user.compile("Events | where ok == true", "sqlite").params, [42n, 1n]);
});

test("maxRows limits the result", () => {
  const limited = kaycue.forUser({ tables: access, maxRows: 10 });
  assert.deepEqual(limited.compile("Events", "mysql").params, [42n, 10n]);
});

test("reports errors with string indexes", () => {
  const query = "Events | where name == '😀' and nope == 1";
  assert.throws(
    () => user.compile(query, "postgres"),
    (error) => {
      assert(error instanceof KqlError);
      const [{ code, span }] = error.diagnostics;
      assert.equal(code, "unknown_column");
      assert.equal(query.slice(span.start, span.end), "nope");
      return true;
    },
  );
  assert.deepEqual(user.check("Events"), []);
  assert.equal(user.check(query).length, 1);
});

test("completes and describes words after a surrogate pair", () => {
  const query = "Events | where name == '😀' and na";
  const { replace, items } = user.complete(query, query.length);
  assert.equal(query.slice(replace.start, replace.end), "na");
  assert.deepEqual(items.map((i) => [i.label, i.kind, i.detail]), [["name", "column", "string"]]);
  assert.equal(user.hover(`${query}me`, query.length).title, "name: string");
  assert.equal(user.hover("Events | ", 100), null);
});

test("hides tables without a rule and hidden columns", () => {
  assert.equal(user.check("Secrets")[0].code, "unknown_table");
  assert.equal(user.check("Events | project tenant")[0].code, "unknown_column");
  assert.deepEqual(user.complete("", 0).items.map((i) => i.label), ["Events"]);
});

test("a mistake in an access rule never allows more rows", () => {
  const rejected = [
    undefined,
    null,
    [],
    {},
    { where: undefined },
    { where: {} },
    { where: { tenant: undefined } },
    { where: { tenant: null } },
    { where: { tenant: [undefined] } },
    // An array with a hole.
    { where: { tenant: new Array(1) } },
    { where: { tenant: NaN } },
    { where: { tenant: "42" } },
    { where: { tenant: 1.5 } },
    { where: { tenant: 2 ** 53 } },
    { where: { tenant: 2n ** 63n } },
    { where: { tenant: { equals: 42 } } },
    { where: { typo: 42 } },
    { wehre: { tenant: 42 }, allRows: true },
    { where: { tenant: 42 }, allRows: true },
    { where: undefined, allRows: true },
    { allRows: false },
    { allRows: 1 },
    { allRows: true, hide: ["typo"] },
    { allRows: true, hide: "tenant" },
  ];
  for (const rule of rejected) {
    assert.throws(() => kaycue.forUser({ tables: { Events: rule } }), KayCueConfigError, inspect(rule));
  }
  assert.throws(() => kaycue.forUser({ tables: { Typo: { allRows: true } } }), KayCueConfigError);
  assert.throws(() => kaycue.forUser({}), KayCueConfigError);
  assert.throws(() => kaycue.forUser({ tables: access, maxRow: 1 }), KayCueConfigError);
  assert.throws(() => kaycue.forUser({ tables: access, maxRows: -1 }), KayCueConfigError);
});

test("changing the options later does not change the access", () => {
  const rule = { where: { tenant: 42 }, hide: ["tenant"] };
  const queries = kaycue.forUser({ tables: { Events: rule } });
  rule.where.tenant = 7;
  rule.hide.length = 0;
  assert.deepEqual(queries.compile("Events", "postgres").params, [42n]);
  assert.equal(queries.check("Events | project tenant").length, 1);
});

test("row filters accept lists and convert numbers to the column's type", () => {
  const params = (where) => kaycue.forUser({ tables: { Events: { where } } }).compile("Events", "postgres").params;
  assert.deepEqual(params({ tenant: [1, 2n], v: 3, ok: true, name: "a" }), [1n, 2n, 3, true, "a"]);
  assert.deepEqual(params({ tenant: [] }), []);
});

test("rejects an invalid schema", () => {
  for (const tables of [
    undefined,
    { T: {} },
    { T: { columns: {} } },
    { T: { columns: { a: "integer" } } },
    { T: { columns: { a: "long" }, sorce: "t" } },
    { T: { columns: { a: "long" }, source: [1] } },
    { T: { columns: { a: undefined } } },
    { T: { columns: { a: ["datetime", "seconds"] } } },
    { T: { columns: { a: {} } } },
    { T: { columns: { a: { unit: "seconds" } } } },
    { T: { columns: { a: { type: "datetime", units: "seconds" } } } },
    { T: { columns: { a: { type: "datetime", unit: undefined } } } },
    { T: { columns: { a: { type: "datetime", unit: 1000 } } } },
    { T: { columns: { a: { type: "datetime", unit: "s" } } } },
    { T: { columns: { a: { type: "bool", storage: undefined } } } },
    { T: { columns: { a: { type: "bool", storage: "Text" } } } },
    { T: { columns: { a: { type: "long", storage: "text" } } } },
    { T: { columns: { a: "long" }, key: undefined } },
    { T: { columns: { a: "long" }, key: ["a"] } },
    { T: { columns: { a: "long" }, key: "b" } },
    { T: { columns: { a: { type: "timespan" } } } },
    { T: { columns: { a: { type: "long", source: undefined } } } },
    { T: { columns: { a: { type: "long", source: ["b"] } } } },
    { T: { columns: { a: { type: "long", source: "" } } } },
    { T: { columns: { a: { type: "dynamic", paths: undefined } } } },
    { T: { columns: { a: { type: "dynamic", paths: [["b", "long"]] } } } },
    { T: { columns: { a: { type: "dynamic", paths: { b: undefined } } } } },
    { T: { columns: { a: { type: "dynamic", paths: { b: "int" } } } } },
    { T: { columns: { a: { type: "dynamic", paths: { "b c": "long" } } } } },
    { T: { columns: { a: { type: "long", paths: { b: "long" } } } } },
    { T: { columns: { a: { type: "long", source: "b" }, b: "long" } } },
  ]) {
    assert.throws(() => new KayCue({ tables }), KayCueConfigError, inspect(tables));
  }
});

test("reads datetimes and timespans that are stored as integers", () => {
  const columns = { id: { type: "long" }, ts: { type: "datetime", unit: "milliseconds" }, d: { type: "timespan", unit: "seconds" } };
  const calls = new KayCue({ tables: { Calls: { columns } } });
  columns.ts.unit = "seconds";
  const query = calls.forUser({ tables: { Calls: { allRows: true } } }).compile("Calls | where ts > datetime(2024-01-01) and d > 1m", "sqlite");
  assert.deepEqual(query.params, [1704067200000n, 60n]);
  assert.deepEqual(query.columns.map((c) => c.type), ["long", "datetime", "timespan"]);
});

test("reads Booleans that are stored as text, and carries the key", () => {
  const columns = { id: "long", failed: { type: "bool", storage: "text" } };
  const runs = new KayCue({ tables: { Runs: { columns, key: "id" } } });
  const user = runs.forUser({ tables: { Runs: { where: { failed: true } } } });
  const query = user.compile("Runs | project failed", "sqlite");
  assert.deepEqual(query.params, ["true"]);
  assert.deepEqual(query.columns, [{ name: "failed", type: "bool" }]);
  assert.deepEqual(query.key, { name: "kaycue_key", type: "long" });
  assert.equal(user.compile("Runs | count", "sqlite").key, null);
  assert.throws(() => runs.forUser({ tables: { Runs: { allRows: true, hide: ["id"] } } }), KayCueConfigError);
});

test("suggests the known paths of a dynamic column", () => {
  const paths = { command: "string", "exit.code": "long", "['file-path']": "string" };
  const docs = new KayCue({ tables: { Docs: { columns: { input: { type: "dynamic", paths } } } } });
  delete paths.command;
  const user = docs.forUser({ tables: { Docs: { allRows: true } } });
  const { items } = user.complete("Docs | where input.", 19);
  assert.deepEqual(items.map((i) => [i.insertText, i.detail]), [["command", "string"], ["exit", "dynamic"], ["['file-path']", "string"]]);
  assert.equal(user.hover("Docs | where input.exit.code", 25).title, "code: long");
});

test("columns can have another name in the database", () => {
  const level = { type: "string", source: "severity" };
  const ts = { type: "datetime", unit: "seconds", source: "created" };
  const calls = new KayCue({ tables: { Calls: { columns: { level, ts } } } });
  const query = calls
    .forUser({ tables: { Calls: { where: { level: "error" } } } })
    .compile("Calls | where ts > datetime(2024-01-01)", "postgres");
  assert.deepEqual(query.columns.map((c) => c.name), ["level", "ts"]);
  assert.match(query.sql, /t\."severity".*t\."created"/);
  assert.throws(() => calls.forUser({ tables: { Calls: { where: { severity: "error" } } } }), KayCueConfigError);
});

test("rejects arguments of the wrong type", () => {
  assert.throws(() => user.compile(undefined, "postgres"), TypeError);
  assert.throws(() => user.compile("Events", "oracle"), KayCueConfigError);
  assert.throws(() => user.complete("Events", -1), TypeError);
});

test("survives unusual text and keeps schemas separate", () => {
  assert.equal(user.check("Events | where name == '\ud800'").length, 0);
  assert.equal(user.check("(".repeat(60_000)).length > 0, true);
  assert.equal(user.check(`Events | where ${"(".repeat(60_000)}`)[0].code, "limit_exceeded");
  assert.equal(user.check("x".repeat(1_000_000))[0].code, "limit_exceeded");
  const other = new KayCue({ tables: { Other: { columns: { a: "long" } } } });
  assert.deepEqual(other.forUser({ tables: { Other: { allRows: true } } }).check("Other"), []);
  assert.deepEqual(user.check("Events"), []);
});

test("provides the session setup statements", () => {
  assert.equal(kaycue.sessionSetup("postgres"), "SET TIME ZONE 'UTC'");
  assert.equal(kaycue.sessionSetup("mysql"), "SET time_zone = '+00:00'");
});
