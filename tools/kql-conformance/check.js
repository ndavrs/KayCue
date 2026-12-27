// Checks KayCue against Microsoft's own KQL analyzer. Every query in golden.txt must be
// valid KQL, and must produce the same column names and types as KayCue reports.
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const service = path.dirname(require.resolve("@kusto/language-service-next/package.json"));
for (const file of ["bridge.min.js", "Kusto.Language.Bridge.min.js"]) {
  vm.runInThisContext(fs.readFileSync(path.join(service, file), "utf8"), file);
}
const { KustoCode, GlobalState, Symbols } = Kusto.Language;

const tables = {
  Events: { id: "Long", name: "String", ts: "DateTime", v: "Real", ok: "Bool" },
  Calls: { id: "Long", ts: "DateTime", started: "DateTime", d: "TimeSpan", us: "TimeSpan" },
  Docs: { id: "Long", input: "Dynamic" },
  Runs: { id: "Long", name: "String", failed: "Bool", live: "Bool" },
  Renamed: { id: "Long", count: "Long", duration: "TimeSpan" },
};
const symbols = Object.entries(tables).map(([table, columns]) => {
  const list = Object.entries(columns).map(([n, t]) => new Symbols.ColumnSymbol(n, Symbols.ScalarTypes[t]));
  return new Symbols.TableSymbol.$ctor5(table, null, list, null);
});
const globals = GlobalState.Default.WithDatabase(new Symbols.DatabaseSymbol.ctor("db", symbols));

const list = (items) => Array.from({ length: items.Count }, (_, i) => items.getItem(i));

const golden = fs.readFileSync(path.join(__dirname, "../../crates/kaycue-core/tests/golden.txt"), "utf8");
let checked = 0;
let failed = 0;
for (const [, query, expected] of golden.matchAll(/^# (.*)\ncolumns: (.*)$/gm)) {
  const code = KustoCode.ParseAndAnalyze(query, globals);
  const errors = list(code.GetDiagnostics()).map((d) => d.Message);
  const actual = list(code.ResultType.Columns).map((c) => `${c.Name}: ${c.Type.Name}`).join(", ");
  checked++;
  if (errors.length || actual !== expected) {
    failed++;
    console.log(`${query}\n  KayCue: ${expected}\n  Kusto:  ${actual} ${errors.join(" ")}`);
  }
}
console.log(`${checked} queries checked, ${failed} failed`);
process.exit(checked && !failed ? 0 : 1);
