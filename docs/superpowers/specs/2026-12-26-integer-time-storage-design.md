# Datetime and timespan columns stored as integers

Date: 2026-12-26 · Status: approved (design B)

## Why

MicroManage stores `ts` as milliseconds since 1970-01-01 UTC and `duration_ms` as a number of
milliseconds, both in SQLite `INTEGER` columns. Its users must be able to write
`where ts > ago(1h)` and `where duration_ms > 30s`, and its time ranges must keep using the
`events_ts` index. KayCue today reads datetimes only in their native form (ISO text on SQLite)
and rejects timespan columns.

## Goals

- A datetime or timespan column can declare that it is stored as an integer count of seconds,
  milliseconds, or microseconds. For a datetime the count starts at 1970-01-01 UTC.
- A datetime column without a declaration keeps today's storage. A timespan column must declare
  a unit, because the databases' own interval types differ.
- Results never show how a column is stored: a datetime comes back like any other datetime, and a
  timespan as a whole number of microseconds.
- Comparisons with a constant use the bare stored column, so the database can use its index.
- Every existing operation works on these columns, and `sum()` and `avg()` accept timespans.
- The same results on Postgres, MySQL, and SQLite, proven at every boundary.

## Non-goals

- Nanoseconds, Kusto ticks, and datetimes stored as `REAL`.
- Giving a column a KQL name that differs from its database name. That is a separate change.

## Approaches

- **A. Convert while reading the table.** Smallest change, but every filter then runs on
  `t.ts * 1000`, so no index can be used. Rejected: the index is a requirement.
- **B. Read the stored integer, convert it in a separate step, and rewrite comparisons with
  constants to use the stored integer.** Chosen. It keeps one exact meaning per plan node, and
  every other operation uses the existing code.
- **C. Carry the stored unit through the whole query.** Rejected: every operation would need a
  version for each unit, and a missed conversion gives a wrong result without an error.

## Design

### Schema and protocol

- `Storage` is `Native` (the default) or `Integer(TimeUnit)`, with `TimeUnit` one of `Seconds`,
  `Milliseconds`, `Microseconds`. `Table::stored_column(name, ty, storage)` adds a column with a
  storage. `Integer` is valid only for `datetime` and `timespan`; a `timespan` column requires it.
- In the protocol a column is `[name, type]` or `[name, type, {"unit": "milliseconds"}]`. The
  options object rejects unknown keys and unknown units. The units are `seconds`,
  `milliseconds`, and `microseconds`.
- Every wrapper gets a way to declare the unit, rejects a unit it does not know, and allows
  `timespan` columns.

### Plan

The scan reads an integer column as it is stored, as a `long` under its own id. The first step
after the row filter is a `Compute` that converts each stored column:

- `FromUnits { value, unit, ty }`: the stored integer times the unit, in microseconds. For a
  datetime, a value outside 0001-01-01 to 9999-12-31T23:59:59.999999 makes the query fail,
  because MySQL and SQLite would otherwise give null. For a timespan, an overflow fails like any
  other integer overflow. Null stays null.

The binder keeps, for each visible stored column, the id of its raw integer and its unit. That
link lasts until the first `Aggregate` step, which drops the raw column. Comparisons are then
rewritten when one side is such a column and the other side uses no columns (a literal, `now()`,
`ago()`, or arithmetic on them):

| KQL | Rewritten |
|---|---|
| `col > c` | `raw > floor(c / u)` |
| `col >= c` | `raw >= ceil(c / u)` |
| `col < c` | `raw < ceil(c / u)` |
| `col <= c` | `raw <= floor(c / u)` |
| `col between (a .. b)` | `raw between ceil(a / u) and floor(b / u)` |
| `col == c`, `col != c` | `raw == c / u` (and `!=`), only for a literal `c` that is a whole multiple of `u` |

A constant on the left is handled by flipping the comparison. Everything else stays unrewritten,
which is still correct but cannot use an index. `sort` and `top` by such a column sort by the raw
integer, because the order is the same.

`ToUnits { value, unit, round_up }` converts a datetime (microseconds since 1970) or a timespan to
a whole number of units, rounding down or up. The binder computes it itself for literals, so
`ToUnits` appears in a plan only for expressions such as `ago(1h)`.

These rewrites assume that converting the column does not fail. A comparison on the bare column
never fails, but converting a stored datetime outside the supported range would. This difference
is documented.

### Aggregates

- `sum(timespan)` is a timespan, with the overflow rules of `sum(long)`.
- `avg(timespan)` is a timespan: the exact sum divided by the number of non-null values, rounded
  toward zero. Kusto works in 100 ns ticks, so its result can differ in the last microsecond,
  which is already a documented difference.

### SQL

- Postgres: datetimes as `TIMESTAMPTZ 'epoch' + (v / k) * INTERVAL '1 second' + (v % k) * INTERVAL
  '…'`, so no floating point is involved. `ToUnits` uses `EXTRACT(EPOCH …)`, which is exact
  `numeric` in Postgres 14 and later.
- MySQL: `TIMESTAMPADD(MICROSECOND, …, '1970-01-01')` and `TIMESTAMPDIFF(MICROSECOND, …)`.
- SQLite: datetimes are already microseconds, so conversion is multiplication.
- A value outside the datetime range is replaced by an expression that makes the database report
  an integer overflow.

## Tests

- Golden SQL for each database, showing the bare column in comparisons.
- Database tests on all three databases: each of the six comparisons at the boundaries of a
  millisecond column with constants that are and are not whole milliseconds, `between`, `ago`,
  `bin`, aggregates, `sort`, nulls, overflow, and an out-of-range datetime.
- A SQLite `EXPLAIN QUERY PLAN` test that shows the index on the stored column being used.
- New `cases.json` cases, and wrapper tests for an unknown unit.

## Left to the builder

The exact SQL of each conversion, the names of the new API items in each wrapper, and the error
messages.
