# JSON values (`dynamic`)

Date: 2026-12-26 · Status: draft, waiting for the four decisions below

## Goal

Users can query JSON columns with KQL paths and conversions, with the same results on Postgres, MySQL, and
SQLite. Example: `Events | where input.command == 'ls' and tolong(input.exit['code']) > 0`.

## Decisions for the owner

1. **How do we learn what Kusto returns?** `tools/kql-conformance` checks names and types only. It never runs a
   query, so it cannot answer questions such as "what is `tolong(dynamic("1.5"))`?".
   *Recommendation:* run Microsoft's free Kusto emulator (`kustainer-linux`) once, and commit its answers as a
   test file. CI then does not need the emulator. The emulator requires accepting Microsoft's license, so the
   owner must agree to that first. Without it, we can accept only what Microsoft's documentation states.
2. **`tostring()` of an object or array.** Exact text is impossible, because `jsonb` and MySQL `JSON` do not
   store the original key order, spaces, or number format. Kusto does not promise a key order either. Whether a
   value is an object is known only while the query runs, so it cannot be rejected earlier.
   *Recommendation:* the query fails in the database, like an integer overflow. The alternative is null, which
   hides the problem. The disadvantage is that one row with an object fails the query, so users must select a
   scalar path. `tostring(input) contains 'x'` as a search over a whole document therefore does not work.
3. **Duplicate keys.** For `{"a":1,"a":2}`, `jsonb` and MySQL return 2, and SQLite returns 1.
   *Recommendation:* document that objects must not have duplicate keys. Matching the others on SQLite would
   need one subquery for each path segment, and would prevent the use of expression indexes.
4. **Hints for known paths** (autocomplete) can be in the first release or a later one.
   *Recommendation:* later. They change the API of all seven wrappers, but they do not affect results.

## What was measured

Kusto's analyzer (types only):

| Expression | Kusto |
|---|---|
| `j.a == 'x'`, `== 5`, `== true`, `in`, `=~`, `contains`, `startswith` | accepted |
| `j.a > 5`, `between (1 .. 5)` | accepted |
| `j.a < 'x'`, `> datetime(...)`, `> 1h` | rejected |
| `j.a + 1` is `long`, `j.a + 1.5` is `real` | accepted |
| `where j.a`, `not(j.a)`, `iff(j.a, ...)`, `bin(j.a, 5)`, `ago(j.a)` | rejected |
| `j.a and b` | accepted, although `where j.a` is not |
| `coalesce(j.a, 'x')`, `sum(j.a)`, `max(j.a)` | rejected |
| `strlen(j.a)`, `strcat(j.a, 'x')` | accepted |
| `by j.a`, `distinct j`, `sort by j.a` | rejected |
| `top 1 by j`, `dcount(j.a)` | accepted |
| `j.where` | rejected; needs `j['where']` |
| `j[-1]`, `j[id]`, `j[s]` | accepted |

Automatic names: `j.a.b[0]` is `j_a_b_0`, `j['x-y']` is `j_x-y`, `j[-1]` is `j_`, `tostring(j.a)` and `tolong(j.a)`
are `j_a`, `tostring(id)` is `id`, `max(tolong(j.a))` is `max_j_a`. A repeated name gets a number (`j_a1`), while
KayCue reports a repeated name as an error today.

The databases (Postgres 16, MySQL 8.0.46, SQLite 3.55):

| Case | Postgres | MySQL | SQLite |
|---|---|---|---|
| `[-1]` | last element | `[last]` works | `[#-1]` works |
| `[0]` on a string | `jsonb` returns the string, a nested `#>` null | returns the string | null |
| `[0]` on an object with the key `"0"` | `#>` returns its value, `->` null | returns the object | null |
| JSON `null` | not SQL null | not SQL null | `json_extract` gives SQL null |
| `{"b":1,"a":2}` as text | keys sorted, spaces added | the same as Postgres | the stored text |
| `1.10` as text | `1.10` | `1.1` | `1.1` |
| `1e3` as text | `1000` (`json`: `1e3`) | `1000.0` | `1000.0` |
| A number above 2^63 - 1 | exact | exact to 2^64 - 1, then approximate | approximate |
| `1E400` | stored | rejected on insert | infinity |
| `"\u0000"` | rejected | works | works |
| Text `'abc'` to an integer | error | 0 | 0 |
| Text `'1.5'` to an integer | error | 1 | 1 |
| Text `'0x1F'` to an integer | 31 on Postgres 16 | 0 | 0 |
| Invalid JSON in the column | impossible | impossible | the query fails |

Therefore, every cast needs a guard that KayCue writes itself. No built-in cast gives the same result three times.

## Design

### Type

- `ScalarType::Dynamic`, written `dynamic` in the protocol. It is `json` or `jsonb` on Postgres, `JSON` on
  MySQL, and JSON text on SQLite. The Postgres scan casts to `jsonb`.
- A JSON `null`, a missing key, and SQL null are all null. The scan and every path turn a JSON `null` into SQL null.
- A row filter on a dynamic column is a `ConfigError`. The column can be hidden.

### Paths

- `a.b`, `a['b']`, `a["b"]`, `a[0]`, and `a[-1]`, in any combination, after a column name. The base must be
  `dynamic`. A computed dynamic column is also a valid base.
- Negative indexes are supported, because all three databases support them.
- An index must be an integer literal. `j[id]` and `j[s]` are rejected.
- A key works only on an object, and an index only on an array. Everything else gives null. Postgres and MySQL
  need a type test before each index, because they accept an index on a scalar.
- Keys and indexes are bound parameters, like all values.
- Limits: 16 segments, and 256 bytes for each key. A key cannot contain a NUL character.

### Conversions

`tostring`, `tolong`, `toreal`, `todouble`, and `tobool` accept a `dynamic` or a value that already has the target
type. Conversions between other types, such as `tostring(ts)`, stay rejected in this version. `toint` stays
rejected, because KayCue has no 32-bit type.

| From JSON | `tostring` | `tolong` | `toreal` | `tobool` |
|---|---|---|---|---|
| string | its text | integer text only | number text only | from the reference file |
| integer in range | its digits | itself | itself | from the reference file |
| other number | shortest form, see below | from the reference file | itself, or null if too large | from the reference file |
| Boolean | from the reference file | from the reference file | from the reference file | itself |
| object, array | the query fails | null | null | null |
| null | from the reference file | null | null | null |

- "From the reference file" means that the answer comes from decision 1. A cell without evidence makes the query
  fail or rejects the conversion. It is never a guess.
- KayCue defines the accepted number text itself: ASCII digits with an optional sign, and for reals an optional
  fraction and exponent. It tests this with string functions before it casts.
- A real needs the same shortest text on each database. SQLite prints 15 digits in some versions and 17 in
  others, so it needs an explicit round-trip test. If a spike cannot make all three match Kusto, `tostring()` of a
  number that is not an integer fails.

### Implicit conversion

Operators accept what Kusto's analyzer accepts in the table above, but only if the reference file shows the
result for every JSON type. The remaining ones are rejected, and the error names the function:
`Convert the dynamic value first, for example tolong(j.a).`

These are rejected although Kusto accepts them, because databases compare JSON values differently: `top` by a
dynamic value, `dcount(j.a)`, `j.a == k.a`, and `j.a + k.a`. `summarize by`, `distinct`, and `sort` reject a dynamic
value with a hint to use `tostring()`. `distinct *` on a table with a visible dynamic column gives the same error.

### Other functions

- `isnull`, `isnotnull`, `isempty`, and `isnotempty` accept dynamic values. `isempty` is true for null and `""`.
- `coalesce` and `iff` accept dynamic values if all results are dynamic.
- Text operators, `strlen`, and `strcat` accept `tostring(...)`. A bare dynamic value follows the implicit rules.
- `parse_json` and `todynamic` stay rejected. Postgres fails on invalid JSON, and Kusto does not. Versions before
  Postgres 16 have no test for valid JSON.

### Results

A dynamic result is JSON text. All databases return the same JSON value, but not the same characters:

- The order of keys and the spaces differ.
- Numbers can have a different form, such as `1.10` and `1.1`. MySQL and SQLite round numbers with more than about
  17 digits.
- Some drivers parse JSON columns themselves, so the SQL casts the result to text on Postgres and MySQL.

A scalar path such as `project x = input.command` also returns JSON text, so a string has quotes. `tostring()`
removes them. The documentation lists all of this.

### Known paths (hints)

A dynamic column can declare paths and their types. Autocomplete suggests them after `input.`, and hover shows the
type. A declared path changes neither the type of an expression nor the validity of a query. The paths of a hidden
column are never shown.

## Non-goals

`mv-expand`, `bag_keys`, `array_length`, `dynamic(...)` literals, computed keys, and indexes on JSON paths.
