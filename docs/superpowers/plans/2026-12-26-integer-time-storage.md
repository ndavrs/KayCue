# Integer Time Storage Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Datetime and timespan columns stored as integer seconds, milliseconds, or microseconds, with index-friendly comparisons, on Postgres, MySQL, and SQLite, through every wrapper.

**Architecture:** The scan reads a stored column as a raw `long`. A `Compute` step right after the row filter converts it with a new plan node `FromUnits`. The binder remembers each converted column's raw id until the first `Aggregate`, and rewrites comparisons with column-free values to compare the raw integer, using a second node `ToUnits` for non-literal datetimes. The wasm protocol gains an optional third element per column, and every wrapper exposes it.

**Tech Stack:** Rust (core, wasm), and the seven wrappers in `packages/`.

**Spec:** `docs/superpowers/specs/2026-12-26-integer-time-storage-design.md`

## Global Constraints

- Every feature gives the same results on Postgres, MySQL, and SQLite, or is rejected on all three. Validity never depends on the dialect.
- The core uses no clock, locale, `HashMap` iteration order, std Unicode tables, or platform-dependent limits.
- Values are bound as parameters. Constants that come from the schema (unit factors, range bounds) may be inlined as numbers.
- MySQL and SQLite parameters are positional: push them in text order.
- If a backend repeats an operand, set the factor in `Expr::new` (`plan.rs`).
- Unit names on the wire: `seconds`, `milliseconds`, `microseconds`. Factors: 1_000_000, 1_000, 1.
- Datetime range: 0001-01-01T00:00:00Z = -62_135_596_800_000_000 µs to 9999-12-31T23:59:59.999999Z = 253_402_300_799_999_999 µs.
- Run before each commit: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test`.
- Database tests: `docker run -d --name kc-pg -e POSTGRES_PASSWORD=kaycue -p 5432:5432 postgres:16` and `docker run -d --name kc-my -e MYSQL_ROOT_PASSWORD=kaycue -e MYSQL_DATABASE=kaycue -p 3306:3306 mysql:8.0`, then `KAYCUE_POSTGRES_URL=postgres://postgres:kaycue@127.0.0.1/postgres KAYCUE_MYSQL_URL=mysql://root:kaycue@127.0.0.1/kaycue cargo test -p kaycue-db-tests`.

## Review Focus

1. A stored integer column on Postgres declared `integer` (int4): `raw * 1000` must not overflow at 32 bits. Cast to `bigint` first. Covered by the db test table, which declares one column `int`.
2. A SQLite stored column holding a `REAL` or text value must make the query fail, not return a wrong datetime. Test in Task 2.
3. `ts == datetime(... .0005)` on a millisecond column must stay unrewritten and return no rows, and `!=` must return every row, including nulls. Test in Task 3.
4. `ts > ago(1h)` must use the raw column on every dialect. Golden in Task 3, and the SQLite `EXPLAIN QUERY PLAN` test.
5. After `summarize by ts`, a comparison on `ts` must not refer to the raw column, which no longer exists. Test in Task 3.

---

### Task 1: Schema API for stored columns

**Files:**
- Modify: `crates/kaycue-core/src/schema.rs`, `crates/kaycue-core/src/types.rs`, `crates/kaycue-core/src/lib.rs`
- Modify: `crates/kaycue-core/src/binder.rs`, `crates/kaycue-core/src/assist.rs` (callers of `Table::columns`)
- Test: `crates/kaycue-core/tests/api.rs`

**Interfaces:**
- Produces, in `types.rs` and re-exported from `lib.rs`:
  - `pub enum TimeUnit { Seconds, Milliseconds, Microseconds }` with `pub fn micros(self) -> i64` and `pub fn as_str(self) -> &'static str` (`"seconds"`, …).
  - `pub enum Storage { Native, Integer(TimeUnit) }`, `Default` = `Native`.
- Produces, in `schema.rs`: `Table::stored_column(self, name, ty: ScalarType, storage: Storage) -> Self`. `Table::column` calls it with `Storage::Native`. `Table.columns` becomes `Vec<(String, ScalarType, Storage)>`.

- [ ] **Step 1: Write failing tests** in `api.rs`:
  - `stored_columns_are_checked`: `Schema::new` fails with a `ConfigError` whose text contains `Column 'd'` for `stored_column("d", Long, Integer(Milliseconds))`, for `column("d", Timespan)` (message names the units), and for `stored_column("d", String, Integer(Seconds))`. It succeeds for `stored_column("ts", DateTime, Integer(Milliseconds))` and `stored_column("d", Timespan, Integer(Seconds))`.
  - `row_filters_cannot_use_stored_columns`: `Translator::new` fails for `allow_rows("T", RowFilter::equals("ts", 5))` on a stored datetime column.
- [ ] **Step 2: Run** `cargo test -p kaycue --test api stored` → FAIL (does not compile).
- [ ] **Step 3: Implement.** In `Table::check`, replace the timespan rejection: `Integer` storage only for `DateTime` and `Timespan`, and `Timespan` requires `Integer`. Update every use of `columns` to the 3-tuple. Add the two types to the `lib.rs` type table: "`DateTime` with `Storage::Integer`: any integer type, counting from 1970-01-01 UTC" and "`Timespan`: any integer type, with `Storage::Integer`".
- [ ] **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** "Let datetime and timespan columns declare integer storage".

### Task 2: Reading stored columns (`FromUnits`)

**Files:**
- Modify: `crates/kaycue-core/src/plan.rs`, `binder.rs`, `sql.rs`, `sql/sqlite.rs`
- Modify: `crates/kaycue-core/tests/common/mod.rs`, `tests/queries.kql`, `tests/golden.txt`
- Modify: `crates/kaycue-db-tests/tests/databases.rs`, `tools/kql-conformance/check.js`

**Interfaces:**
- Consumes: `Storage`, `TimeUnit` (Task 1).
- Produces, in `plan.rs`: `ExprKind::FromUnits { value: Box<Expr>, unit: TimeUnit }`. Documented as: "The stored integer `value` times the unit, in microseconds. The type is `datetime` or `timespan`. For a datetime, a value outside 0001-01-01 to 9999-12-31T23:59:59.999999 makes the query fail. On SQLite, a value that is not an integer makes the query fail. Null stays null."
- Produces, in `binder.rs`: `Binder.stored: BTreeMap<ColumnId, (ColumnId, TimeUnit)>`, from converted id to (raw id, unit). It is cleared in `Binder::aggregate`.
- Produces, in `tests/common/mod.rs`: a table `Calls` with source `["app", "calls"]` and columns `id` (long), `ts` (datetime, milliseconds), `started` (datetime, seconds), `d` (timespan, milliseconds), `us` (timespan, microseconds). The policy allows all its rows.

- [ ] **Step 1: Write failing tests.**
  - `queries.kql`: add `Calls`, `Calls | project ts, started, d, us`, `Calls | extend e = ts + d, f = started - ts | where isnull(d)`.
  - `databases.rs`: in `connect()`, create a second temporary table `kaycue_test_calls (id int, ts bigint, started int, d bigint, us bigint)` on all three databases. Its rows include `ts` = 1704067200000 (2024-01-01), -1 ms, null, and `d` = 1500, -1, null. Add `fn calls_schema()`, `fn expect_calls(cases)` following `expect`, and a test `stored_time_columns`. It covers output in µs for each column, `ts + d`, `ts - started`, `bin(ts, 1h)`, `min`/`max` of `ts` and `d`, nulls, and `sort by ts`.
  - `databases.rs`: `stored_datetimes_out_of_range_fail` inserts `ts = 253402300800000` (one ms past 9999) and `-62135596800001` into a fresh row. `T | project ts` must be an error on all three, and `d = 9223372036854775807` makes `project d` an error on all three.
  - `databases.rs`: `sqlite_rejects_stored_values_that_are_not_integers`: `ts` holding `1.5` and `'abc'` (in a column without a declared type) makes the query fail.
  - `check.js`: add the `Calls` table with Kusto types (`ts`, `started`: DateTime; `d`, `us`: TimeSpan).
- [ ] **Step 2: Run** `cargo test --test golden` → FAIL (Calls unknown).
- [ ] **Step 3: Implement `FromUnits`.**
  - In the binder, after the row filter, push a `Compute` with one `FromUnits` per visible stored column. Hidden columns are not converted. `ScanColumn.ty` is `Long` for a stored column, under the column's position id. The scope column gets the new id. Set `may_overflow` for a timespan whose unit is not microseconds. A datetime cannot overflow after the range check.
  - SQL for a stored value `x` (on Postgres cast to `bigint` first), with unit factor `k`, and bounds `lo = ceil(MIN/k)` and `hi = floor(MAX/k)` inlined:
    - The datetime range check on Postgres and MySQL is `CASE WHEN x BETWEEN lo AND hi THEN x ELSE x * 9223372036854775807 END`, which makes the database report an overflow. On SQLite it is `CASE typeof(x) WHEN 'integer' THEN CASE WHEN x BETWEEN lo AND hi THEN x ELSE FAIL END WHEN 'null' THEN NULL ELSE FAIL END`. The timespan check on SQLite uses the same typeof test, without bounds.
    - Postgres datetime: `TIMESTAMPTZ '1970-01-01 00:00:00+00' + (c / k) * INTERVAL '1 second' + (c % k) * INTERVAL '1 <unit>'`. For seconds, use `c * INTERVAL '1 second'`.
    - MySQL datetime: `TIMESTAMPADD(MICROSECOND, c * k, CAST('1970-01-01 00:00:00' AS DATETIME(6)))`.
    - SQLite datetime: `(c * k)`.
    - Timespan on all three: `(x * k)`, or `x` when `k` = 1.
  - In `Expr::new`, the factor for `FromUnits` is the most copies of `value` that any backend writes (Postgres: 2 × the 3 copies in the check, so 6).
- [ ] **Step 4: Run** `UPDATE_GOLDEN=1 cargo test --test golden`, review the diff of `golden.txt` (only new queries changed), then run `cargo test` and the database tests → PASS. Run the conformance check: `(cd tools/kql-conformance && npm ci && npm test)`.
- [ ] **Step 5: Commit** "Read datetime and timespan columns stored as integers".

### Task 3: Comparisons and sorts on the stored integer (`ToUnits`)

**Files:**
- Modify: `plan.rs`, `binder.rs`, `sql.rs`, `sql/sqlite.rs`, `tests/queries.kql`, `tests/golden.txt`, `databases.rs`, `lib.rs` (documentation)

**Interfaces:**
- Consumes: `Binder.stored` (Task 2).
- Produces, in `plan.rs`: `ExprKind::ToUnits { value: Box<Expr>, unit: TimeUnit, round_up: bool }`, of type `long`. Documented as: "A datetime's microseconds since 1970-01-01, divided by the unit, rounded down, or up if `round_up`."
- Produces, in `binder.rs`: `fn stored_side(&self, e: &Expr) -> Option<(ColumnId, TimeUnit, ScalarType)>`, and `fn bound(&mut self, c: Expr, unit: TimeUnit, round_up: bool) -> Option<Expr>`. `bound` returns a `long` literal for a literal `c`, computed with `div_euclid`. For a datetime without columns, it returns `ToUnits`. Otherwise it returns `None`.

- [ ] **Step 1: Write failing tests.**
  - `queries.kql`: `Calls | where ts > datetime(2024-01-01) and ts <= ago(1h) and d >= 1s and d < 1500ms`, `Calls | where ts between (datetime(2024-01-01) .. 1d) and ts == datetime(2024-01-01) and ts != datetime(2024-01-01 00:00:00.0005)`, `Calls | top 5 by ts`, `Calls | summarize by ts | where ts > datetime(2024-01-01)`.
  - `databases.rs` test `stored_comparisons_at_boundaries`: on a millisecond `ts` with rows at 1704067200000 and 1704067200001 and a null, use each of `>`, `>=`, `<`, `<=`, `==`, `!=` against `datetime(2024-01-01)`, `datetime(2024-01-01 00:00:00.0005)`, and `datetime(2024-01-01 00:00:00.001)`. Also `between` with fractional ends, the same for `d` against `1ms` and `1500us`, a constant on the left (`datetime(2024-01-01) < ts`), and `ts > ago(36500d)`. The expected ids come from converting by hand. Every case must match on all three databases.
  - `databases.rs` test `sqlite_uses_index_on_stored_datetime`: `CREATE INDEX c_ts ON C (ts)`, and the plan of `C | where ts > ago(1h) | take 5` and of `C | top 5 by ts` mentions `c_ts`.
- [ ] **Step 2: Run** the golden and db tests → FAIL.
- [ ] **Step 3: Implement.**
  - In `binary()` for `Lt`/`Le`/`Gt`/`Ge`, and in the `Between` arm: when one side is a stored column and the other `bound(...)` is `Some`, build the comparison on `Column(raw)` (type `long`), using the rounding in the spec's table. Swap the operator when the column is on the right.
  - For `==`/`!=`: only a literal that is a whole multiple of `k`.
  - In `sort_key`: a key that is exactly a stored column sorts by `Column(raw)`.
  - SQL for `ToUnits`: first `m` = micros since 1970: Postgres `CAST(EXTRACT(EPOCH FROM v) * 1000000 AS bigint)`, MySQL `TIMESTAMPDIFF(MICROSECOND, CAST('1970-01-01 00:00:00' AS DATETIME(6)), v)`, SQLite `v`.
    - Floor: `((m - (((m % k) + k) % k)) / k)`, with `DIV` on MySQL.
    - Ceil: the floor of `m + k - 1`.
    - When `k` = 1, it is `m`.
    - Use `checked(v)`.
  - Document in `lib.rs` under "Differences from Kusto": a comparison with a constant reads the stored integer directly, so it does not fail for a stored datetime outside the supported range.
- [ ] **Step 4: Run** `UPDATE_GOLDEN=1 cargo test --test golden`, check that the new SQL compares the bare `c<raw>`, and run all tests and the database tests → PASS.
- [ ] **Step 5: Commit** "Compare stored time columns as integers, so indexes work".

### Task 4: `sum()` and `avg()` of timespans

**Files:**
- Modify: `plan.rs`, `binder.rs` (`aggregate_call`), `sql.rs` (`aggregate`), `catalog.rs` (signatures), `queries.kql`, `golden.txt`, `databases.rs`

**Interfaces:**
- Produces, in `plan.rs`: `Aggregate::AvgTimespan(Expr)`, documented as: "The mean of the non-null values, truncated toward zero. Null when there are none. It never overflows."

- [ ] **Step 1: Write failing tests:** `queries.kql` gets `Calls | summarize sum(d), avg(d), min(d), max(d) by bin(ts, 1h)`. The `databases.rs` aggregate test covers `sum(d)`, `avg(d)` with a negative mean that is not whole (−1 and −2 ms → −1500 µs; also 1 µs and 2 µs → 1), with no rows (sum 0, avg null), and a `sum` overflow error.
- [ ] **Step 2: Run** → FAIL ("sum() does not work on a timespan").
- [ ] **Step 3: Implement.** `sum` accepts `Timespan` and uses the existing integer paths. `avg` of a `Timespan` gives `AvgTimespan` of type `timespan`.
  - Postgres: `CAST(div(SUM(x), NULLIF(COUNT(x), 0)) AS bigint)`.
  - MySQL: `(SUM(x) DIV NULLIF(COUNT(x), 0))`.
  - SQLite: `(SUM(x) / NULLIF(COUNT(x), 0))`.
  - Use `checked(x)`, and set the factor of 2 in `Expr::new` if needed.
  - Update the catalog's documentation of `sum` and `avg`.
- [ ] **Step 4: Run** → PASS, and the conformance check.
- [ ] **Step 5: Commit** "Allow sum() and avg() of timespans".

### Task 5: Protocol

**Files:**
- Modify: `crates/kaycue-wasm/src/lib.rs`, `crates/kaycue-wasm/PROTOCOL.md`, `crates/kaycue-wasm/cases.json`

**Interfaces:**
- Produces: a column on the wire is `[name, type]` or `[name, type, {"unit": "seconds"|"milliseconds"|"microseconds"}]`. The options object has `deny_unknown_fields`. `parse_type` accepts `timespan`.

- [ ] **Step 1: Write failing tests.** In `cases.json`, add a table `Calls` to `tables`, with `["ts", "datetime", {"unit": "milliseconds"}]` and `["d", "timespan", {"unit": "milliseconds"}]`. Add the cases "compile a stored datetime for SQLite", "rejects an unknown unit" (`"minutes"`), "rejects an unknown column option" (`{"unit": "seconds", "zone": "UTC"}`), "rejects a timespan column without a unit", and "rejects a unit on a string column". The `setSchema` requests carry their own `tables`. In the unit tests, a column of four elements and a unit of the wrong JSON type are errors.
- [ ] **Step 2: Run** `cargo test -p kaycue-wasm` → FAIL.
- [ ] **Step 3: Implement** the column as a serde untagged enum of a 2-tuple and a 3-tuple. Error messages name the column and list the units. Document the option in `PROTOCOL.md` under `tables`, and add to "What a wrapper must do": "Pass the unit of a column exactly, or reject it. Never drop it, because the core would then read the integers as ISO text."
- [ ] **Step 4: Run** `UPDATE_GOLDEN=1 cargo test -p kaycue-wasm`, review the responses, then `cargo test` → PASS. Run `cargo xtask dist`.
- [ ] **Step 5: Commit** "Carry the storage unit of a column in the protocol".

### Task 6: Wrappers

One commit per wrapper. Each wrapper: (1) its shared-cases runner converts the new 3-element columns into its public API, so `cases.json` from Task 5 fails first; (2) the public API accepts a unit; (3) it rejects unknown option keys in the dynamic languages, and never drops a unit; (4) `timespan` is allowed as a table column type; (5) README, types, and doc comments mention the unit; (6) one language-specific test for a misspelled option. Read the package README for its test command, and run it.

API shape for each wrapper:
- **Node** (`packages/node`): `columns: { ts: { type: "datetime", unit: "milliseconds" } }`, besides the plain string. Update `index.d.ts` with `ColumnDefinition`, `TimeUnit`, and add `"timespan"` to `ColumnType`. Run `npm run build && npm test`.
- **Python** (`packages/python`): the same dict form in `columns`. Update the `TypedDict`/`Literal` types.
- **Ruby** (`packages/ruby`): `columns: { "ts" => { type: "datetime", unit: "milliseconds" } }`, with string or symbol keys as the existing code allows.
- **PHP** (`packages/php`): `'ts' => ['type' => 'datetime', 'unit' => 'milliseconds']`.
- **Go** (`packages/go`): a `Unit TimeUnit` field on `Column` (`json:"-"`), with constants `Seconds`, `Milliseconds`, `Microseconds`. The wire column becomes `[]any`.
- **Java** (`packages/java`): a `TimeUnit` enum in package `kaycue` (not `java.util.concurrent.TimeUnit`), and an overload `Table.column(String, ColumnType, TimeUnit)`. Update the `ColumnType.fromName` message.
- **.NET** (`packages/dotnet`): an enum `TimeUnit`, and a `TableDefinition` constructor that also accepts `(string Name, ColumnType Type, TimeUnit? Unit)` tuples. Update the `TimeSpan` doc comment.

- [ ] For each wrapper: change the cases runner → run tests (FAIL) → implement → run tests (PASS) → commit "<Language>: declare the unit of a stored time column".

### Task 7: Finish

- [ ] Run the full local suite: `cargo fmt --all --check`, clippy, `cargo test`, the database tests against Docker, the conformance check, and every wrapper's tests that the local machine can run. List the wrappers that could only be checked in CI.
- [ ] Push the branch, open a pull request, wait for CI, fix failures, and merge once it is green.

## Handoff (2026-12-26)

Work moved to a cloud session, which has Postgres and MySQL available, so the database tests can run there.

- Task 1: the code and tests are written and committed, but `cargo test` has not been run yet. Start by running it, then commit any fixes. Then continue with Task 2.
- The execution ledger (`.superpowers/sdd/…/progress.md`) is git-ignored and stayed on the local machine. Use this section and `git log` instead.
- Approach: native execution (one session implements every task, then one fresh reviewer checks the whole branch). Merge the pull request once CI is green, then start branch 2 (column renaming). Ask the user before starting it, because they have not yet confirmed that it is in scope.
