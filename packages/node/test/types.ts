// Checked by the TypeScript compiler, and never run.
import { type ColumnType, KayCue, KqlError } from "../src/index.js";

const kaycue = new KayCue({ tables: { Events: { columns: { id: "long" } } } });
const user = kaycue.forUser({ tables: { Events: { where: { id: [1, 2n] }, hide: [] } }, maxRows: 5 });
const { sql, params }: { sql: string; params: unknown[] } = user.compile("Events", "postgres");
user.hover("Events", 0)?.title.toUpperCase();
const report = (error: unknown) => (error instanceof KqlError ? error.diagnostics.map((d) => d.span.start) : []);
report([sql, params]);

// @ts-expect-error A rule must say which rows it allows.
kaycue.forUser({ tables: { Events: {} } });
// @ts-expect-error The two options contradict each other.
kaycue.forUser({ tables: { Events: { allRows: true, where: { id: 1 } } } });
// @ts-expect-error A missing value must not type-check.
kaycue.forUser({ tables: { Events: { where: { id: undefined } } } });
// @ts-expect-error This type does not exist.
new KayCue({ tables: { Events: { columns: { id: "integer" } } } });
new KayCue({
  tables: { T: { columns: { a: "long", b: { type: "datetime" }, c: { type: "timespan", unit: "seconds" } } } },
});
// @ts-expect-error A timespan needs a unit.
new KayCue({ tables: { T: { columns: { a: "timespan" } } } });
// @ts-expect-error This unit does not exist.
new KayCue({ tables: { T: { columns: { a: { type: "datetime", unit: "minutes" } } } } });
// @ts-expect-error A string has no unit.
new KayCue({ tables: { T: { columns: { a: { type: "string", unit: "seconds" } } } } });
const plain: Record<string, ColumnType> = { a: "long" };
new KayCue({ tables: { T: { columns: plain } } });
new KayCue({
  tables: { T: { columns: { a: { type: "long", source: "b" }, c: { type: "timespan", unit: "seconds", source: "d" } } } },
});
new KayCue({ tables: { T: { columns: { a: { type: "dynamic", source: "b", paths: { "c.d": "long", e: "timespan" } } } } } });
// @ts-expect-error A string has no paths.
new KayCue({ tables: { T: { columns: { a: { type: "string", paths: { b: "long" } } } } } });
new KayCue({ tables: { T: { columns: { a: { type: "bool", storage: "text", source: "b" } }, key: "a" } } });
// @ts-expect-error Only a bool can be stored as text.
new KayCue({ tables: { T: { columns: { a: { type: "long", storage: "text" } } } } });
const key: string | undefined = user.compile("Events", "postgres").key?.name;
report(key);
