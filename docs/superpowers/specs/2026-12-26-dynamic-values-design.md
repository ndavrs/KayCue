# JSON values (`dynamic`)

Date: 2026-12-26 · Status: implemented

## Goal

Users can query JSON columns with KQL paths and conversions, with the same results on Postgres, MySQL, and
SQLite. Example: `Events | where tostring(input.command) == 'ls' and tolong(input.exit['code']) > 0`.

## Decisions

1. **Source of Kusto's behavior.** Only Microsoft's public documentation and the MIT-licensed analyzer in
   `tools/kql-conformance` are used. The Kusto emulator was rejected, because its license forbids commercial,
   non-profit, and revenue-generating use. **Do not run the emulator for this project.**
2. **A case that the documentation does not define makes the query fail.** Whether a value is such a case is known
   only while the query runs, so it cannot be rejected earlier.
3. **`tostring()` of an object or array fails.** Exact text is impossible, because `jsonb` and MySQL do not store the
   original form, and the documentation says that Kusto does not preserve the order of keys either.
4. **Duplicate keys** in an object are documented as unsupported.
5. **Known paths** are hints for editors only.

## What the documentation says

From `learn.microsoft.com/kusto/query`:

- `tostring(null)` is an empty string. A conversion that is not successful gives null.
- `tolong("123")` is 123, `toreal("123.4")` is 123.4, `tobool("true")` is true, and `tobool(1)` and `tobool(123)` are true.
- `parse_json` shows `118.0` as `118`, so a whole number has no fraction in text.
- `arr[-1]` is the last element. `isnull` is false for `""`, `[]`, and `{}`, and `isempty` is false for `[]` and `{}`.
- It does not define `tolong(1.5)`, `tolong("+5")`, `tolong(true)`, `tobool("True")`, or the text of a number with an
  exponent.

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
- Limits: 16 parts, and 256 bytes for each key. A key cannot be empty, and it cannot contain a double quote, a
  backslash, or a control character, because SQLite versions differ in how they read these.
- Postgres uses a `jsonpath` in strict mode, which follows these rules by itself.

### Conversions

`tostring`, `tolong`, `toreal`, `todouble`, and `tobool` accept a `dynamic` or a value that already has the target
type. Conversions between other types, such as `tostring(ts)`, stay rejected in this version.

A number whose value is whole, such as `1.0` or `1e3`, counts as an integer, because `jsonb` does not store how it
was written. "Fails" means that the query fails.

| JSON | `tostring` | `tolong` | `toreal` | `tobool` |
|---|---|---|---|---|
| null, or missing | empty | null | null | null |
| integer that fits in 64 bits | its digits | itself | itself | false for 0, otherwise true |
| larger integer | fails | null | nearest real | true |
| fraction | up to 15 digits without an exponent, otherwise fails | fails | itself | fails |
| `true`, `false` | `true`, `false` | fails | fails | itself |
| text with only digits, or `-` and digits | itself | the number, or null if it does not fit | the number | fails |
| text of another JSON number, such as `1.5` | itself | fails | the number, or fails if it is too large | fails |
| text with an unusual number: `+5`, ` 5 `, `5.`, `.5`, `0x1F` | itself | fails | fails | fails |
| text `NaN`, `inf`, `-Infinity` | itself | null | fails | null |
| text `true`, `false` | itself | null | null | true, false |
| text such as `True` or `true ` | itself | null | null | fails |
| other text | itself | null | null | null |
| object, array | fails | null | null | null |

Beyond 2^53, MySQL and SQLite cannot tell whether a number written as a fraction or with an exponent is exact.
They fail there, and Postgres can return a result.

### Implicit conversion

Microsoft's KQL documentation (671 pages) uses a dynamic value without a conversion in three ways, and otherwise says
to convert it before a comparison:

- `DynamicColumn.SomeKey == "Rare value"` (best practices)
- `asset.properties.system_tags contains "admin_tier_0"` (graph sample data)
- `user.properties.admincount == false` (graph sample data)

KayCue accepts these and their direct relatives:

| Operators | Other side | Meaning |
|---|---|---|
| `==`, `!=`, `=~`, `!~`, `in`, `!in`, `in~`, `!in~` | text literals | A JSON string is compared as text. No other value equals the text. |
| `contains`, `startswith`, `endswith`, and their variants | any string | The same as `tostring()` on the left side, so an object or array fails. |
| `==`, `!=` | `true` or `false` | A JSON Boolean is compared. Null and other text or objects equal neither. A number, and text that looks like a number or Boolean fail. |

As for other types, null equals no value, so `!=` is true for a missing part.

Kusto reads some JSON strings as numbers, dates, timespans, or GUIDs. How it compares those with text is not
documented. Therefore, a text literal that looks like one of these, or like `null`, `true`, or JSON, needs an explicit
`tostring()`. This is decided when the query is compiled, so `input.command == 'ls'` never fails in the database.

Every other operator is rejected, and the error names the function: `Convert this dynamic value with tolong() first.`
This includes `j.a > 5` and `j.a == 5`, which the analyzer accepts, but the documentation does not define for a value that is
not a number.

`summarize by`, `distinct`, `sort`, `top`, and `dcount` reject a dynamic value with a hint to use `tostring()`. This
includes `distinct *` on a table with a visible dynamic column.

### Other functions

- `isnull`, `isnotnull`, `isempty`, and `isnotempty` accept dynamic values. `isempty` is true for null and `""`.
- `coalesce` and `iff` accept dynamic values if all results are dynamic.
- `strlen` and `strcat` accept `tostring(...)`, and not a bare dynamic value.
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

A dynamic column can declare paths and their types. A path is written as in a query, without the column name, such as
`exit.code` or `items[0].id`, and an index stands for every element. The core parses it, so wrappers pass the text on.

- Autocomplete suggests the next key after a dot. It writes a key that needs quotes as `['key']`, which is valid after
  the dot. Hover shows the type of a key.
- The hints follow a value into other columns, for example after `extend e = input.exit`.
- A declared path changes neither the type of an expression nor the validity of a query.
- The paths of a hidden column are never shown, because the hints belong to the columns that a query can see.
- An invalid or repeated path, and a path in a column that is not dynamic, are configuration errors.

## Non-goals

`mv-expand`, `bag_keys`, `array_length`, `dynamic(...)` literals, computed keys, and indexes on JSON paths.
