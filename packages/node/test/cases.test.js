// Runs the cases that every language wrapper shares through this package's public API.
// Each case is a message to the core and its response, as described in PROTOCOL.md.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { KayCue, KayCueConfigError, KqlError } from "../src/index.js";

const { tables, cases } = JSON.parse(readFileSync(new URL("../../../crates/kaycue-wasm/cases.json", import.meta.url), "utf8"));

const toOptions = ({ paths, ...options }) => ({ ...options, ...(paths && { paths: Object.fromEntries(paths) }) });
const toColumn = ([name, type, options]) => [name, options ? { type, ...toOptions(options) } : type];
const toSchema = (tables) => ({
  tables: Object.fromEntries(
    tables.map(({ name, columns, ...table }) => [name, { ...table, columns: Object.fromEntries(columns.map(toColumn)) }]),
  ),
});
const toValue = (value) => ("bigInt" in value ? BigInt(value.bigInt) : Object.values(value)[0]);
const toRule = ({ rows, hide }) => {
  if (rows === "all") return { allRows: true, hide };
  const where = rows.where.map(({ column, test }) => [column, test.in ? test.in.map(toValue) : toValue(test.equals)]);
  return { where: Object.fromEntries(where), hide };
};
const toAccess = (access) => Object.fromEntries(access.map((rule) => [rule.table, toRule(rule)]));

const shared = new KayCue(toSchema(tables));

function send({ method, access, maxRows, query, offset, dialect, tables }) {
  if (method === "setSchema") return new KayCue(toSchema(tables));
  if (method === "sessionSetup") return { sql: shared.sessionSetup(dialect) };
  const user = shared.forUser({ tables: toAccess(access), ...(maxRows !== null && { maxRows }) });
  switch (method) {
    case "checkAccess":
      return {};
    case "compile":
      return user.compile(query, dialect);
    case "check":
      return { diagnostics: user.check(query) };
    case "complete":
      return user.complete(query, offset);
    case "hover":
      return { hover: user.hover(query, offset) };
  }
  throw new Error(`This test does not support the method '${method}'.`);
}

for (const { name, request, response } of cases) {
  test(name, () => {
    if (response.configError) {
      assert.throws(() => send(request), KayCueConfigError);
    } else if (request.method === "compile" && response.diagnostics) {
      assert.throws(
        () => send(request),
        (error) => {
          assert(error instanceof KqlError);
          assert.deepEqual(error.diagnostics, response.diagnostics);
          return true;
        },
      );
    } else {
      const params = response.params?.map((p) => (typeof p === "object" ? BigInt(p.bigInt) : p));
      assert.deepEqual(send(request), { ...response, ...(params && { params }) });
    }
  });
}
