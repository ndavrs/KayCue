// Checks that the real drivers accept KayCue's parameters. The SQL itself is tested in
// crates/kaycue-db-tests, which uses the same environment variables.
import assert from "node:assert/strict";
import test from "node:test";
import { openDatabase } from "../examples/database.js";
import { KayCue } from "../src/index.js";

const kaycue = new KayCue({
  tables: { T: { source: "kaycue_node_test", columns: { id: "long", name: "string", ts: "datetime", v: "real", ok: "bool" } }, J: { source: "kaycue_node_test", columns: { id: "long", j: "dynamic" } } },
});
const user = kaycue.forUser({ tables: { T: { where: { id: [1, 2, 9007199254740993n] } }, J: { allRows: true } }, maxRows: 100 });

for (const [name, variable] of [["SQLite", null], ["Postgres", "KAYCUE_POSTGRES_URL"], ["MySQL", "KAYCUE_MYSQL_URL"]]) {
  test(name, async () => {
    assert(!variable || process.env[variable], `Set ${variable} to run this test.`);
    const url = new URL(variable ? process.env[variable] : "sqlite::memory:");
    if (name === "MySQL" && url.hostname === "127.0.0.1") {
      // mysql2 needs this for a password login without TLS, which is safe only on one machine.
      url.searchParams.set("allowPublicKeyRetrieval", "true");
    }
    const db = await openDatabase(url.href, kaycue);
    const statement = (sql) => db.run({ sql, params: [] });
    const run = (query) => db.run(user.compile(query, db.dialect));
    const timestamp = { postgres: "timestamptz", mysql: "datetime(6)", sqlite: "text" }[db.dialect];
    await statement("DROP TABLE IF EXISTS kaycue_node_test");
    await statement(`CREATE TABLE kaycue_node_test (id bigint, name varchar(20), ts ${timestamp}, v double precision, ok boolean)`);
    try {
      await statement(`INSERT INTO kaycue_node_test VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true),
        (2, 'é😀', '2024-01-01 11:00:00', 1e300, false), (9007199254740993, 'A', NULL, NULL, NULL), (3, 'b', NULL, 1, true)`);

      // Node.js refuses to read this large id from SQLite as a number, so it is read as text parts.
      const ids = async (query) =>
        (await run(`${query} | project high = id / 1000000, low = id % 1000000`)).map((r) =>
          String(BigInt(r.high) * 1000000n + BigInt(r.low)),
        );
      assert.deepEqual(await ids("T | sort by id asc"), ["1", "2", "9007199254740993"]);
      assert.deepEqual(await ids("T | where id == 9007199254740993"), ["9007199254740993"]);
      assert.deepEqual(await ids("T | where v == 0.1 and ok == true"), ["1"]);
      assert.deepEqual(await ids("T | where v == 1e300 and ok == false"), ["2"]);
      assert.deepEqual(await ids("T | where name == 'é😀'"), ["2"]);
      assert.deepEqual(await ids("T | where name =~ 'a' | sort by id asc | take 1"), ["1"]);
      assert.deepEqual(await ids("T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)"), ["2"]);

      await statement("ALTER TABLE kaycue_node_test ADD COLUMN j json");
      await statement(`UPDATE kaycue_node_test SET j = '{"é k": "😀", "n": [5, 1.5, 7]}' WHERE id = 1`);
      const [json, ...others] = await run("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j");
      assert.deepEqual([json.s, Number(json.n), JSON.parse(json.j), others], ["😀", 7, { "é k": "😀", n: [5, 1.5, 7] }, []]);

      const [row] = await run("T | where id == 1 | extend day = bin(ts, 1d)");
      assert.equal(new Date(row.ts).toISOString(), "2024-01-01T10:00:00.000Z");
      assert.equal(new Date(row.day).toISOString(), "2024-01-01T00:00:00.000Z");
    } finally {
      await statement("DROP TABLE kaycue_node_test");
      await db.close();
    }
  });
}
