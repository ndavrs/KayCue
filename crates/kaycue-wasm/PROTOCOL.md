# The KayCue wrapper protocol

Every language uses the same core, compiled into one file: `kaycue.wasm`. A language wrapper loads this file and exchanges JSON messages with it. This document describes those messages, and what each wrapper must do.

A wrapper contains no KQL logic. New operators, functions, errors, and suggestions therefore work in every language after a rebuild.

## Calling the core

`kaycue.wasm` needs no imports. It exports its `memory` and three functions:

| Function | Purpose |
|---|---|
| `kaycue_reserve(length) → address` | Makes room for a request of `length` bytes |
| `kaycue_call() → length` | Handles the request, and returns the length of the response in bytes |
| `kaycue_response() → address` | Returns the address of the response |

To send a message:

1. Encode the request as UTF-8 JSON.
2. Call `kaycue_reserve` with its length, and write the bytes to `memory` at the returned address.
3. Call `kaycue_call`, and then `kaycue_response`.
4. Read the response from `memory`, and decode it as UTF-8 JSON.

Get a new view of `memory` after each call, because the memory can move when it grows. Read addresses and lengths as unsigned 32-bit integers.

An instance holds one schema and one message at a time. Therefore, create one instance for each schema, and never use an instance from two threads at once. If a call fails with a WebAssembly error, discard the instance, because its state is unknown.

## Messages

Every request has a `method`. All listed fields are required, except where the text below says otherwise, and unknown fields are rejected.

| Method | Other fields | Response |
|---|---|---|
| `setSchema` | `tables` | `{}` |
| `checkAccess` | `access` | `{}` |
| `compile` | `access`, `maxRows`, `query`, `dialect` | `{sql, params, columns, key}`, or `{diagnostics}` if the query has errors |
| `check` | `access`, `query` | `{diagnostics}`, which is empty for a valid query |
| `complete` | `access`, `query`, `offset` | `{replace, items}` |
| `hover` | `access`, `query`, `offset` | `{hover}`, which can be null |
| `sessionSetup` | `dialect` | `{sql}` |

Send `setSchema` first. It replaces any earlier schema.

Any request can also return `{"configError": "..."}`. This means that the application made a mistake, and not the user. Report it with a different error type, because applications must not show it to users.

`cases.json` contains a request and a response for each of these.

### Fields

- **`tables`** is a list of `{"name", "source", "columns"}`, and each can also have a `key`. `source` is the name in the database, as a list of parts. `columns` is a list of `[name, type]` or `[name, type, options]`, in order. The types are `bool`, `long`, `real`, `string`, `datetime`, `timespan`, and `dynamic`, which is a JSON column.
  - The options are an object with at least one of `unit`, `storage`, `source`, and `paths`.
  - `"unit": "milliseconds"` means that the database stores the column as an integer number of units. For a `datetime`, the count starts at 1970-01-01 UTC. The units are `seconds`, `milliseconds`, and `microseconds`. Only `datetime` and `timespan` columns can have a unit, and `timespan` columns must have one.
  - `"storage": "text"` means that the database stores a `bool` column as the text `true` or `false`. No other column can have it.
  - `"source": "duration_ms"` is the name of the column in the database, if it differs from the KQL name. Access rules and responses use only the KQL name. Two columns of a table cannot have the same source.
  - `"paths": [["exit.code", "long"], ["items[0].name", "string"]]` lists paths that the values of a `dynamic` column usually have, and their types. A path is written as in a query, without the column name, and an index stands for every element. The core uses this only for `complete` and `hover`. A wrapper passes the text of a path unchanged.
  - `"key": "id"` names the column that identifies a row, by its KQL name. Leave the field out if there is none, because null is an error. An access rule that hides the key is a `configError`.
- **`access`** is a list of `{"table", "rows", "hide"}`:
  - `rows` is `"all"`, or `{"where": [...]}` with at least one condition. Every condition must match.
  - A condition is `{"column": "tenant_id", "test": {"equals": value}}`, or uses `{"in": [value, ...]}`. An empty `in` list matches no rows.
  - A value is `{"bool": true}`, `{"string": "a"}`, `{"number": 1.5}`, or `{"bigInt": "42"}`. Use `bigInt` for integers if the language has an integer type. The core converts it for a `real` column, and rejects an integer that a `real` cannot hold exactly.
  - `hide` is a list of column names, which can be empty.
- **`maxRows`** is a whole number, or null for no limit.
- **`dialect`** is `postgres`, `mysql`, or `sqlite`.
- **`params`** contains Booleans, strings, and numbers for `real` values. Integers are `{"bigInt": "42"}`, because many JSON parsers lose digits of large numbers.
- **`columns`** in a response is a list of `{"name", "type"}`. A `timespan` is always a whole number of microseconds, whatever the unit of the column. A `dynamic` is JSON text, and a wrapper must not promise its exact form, because the databases write it differently.
- **`key`** in a response is a `{"name", "type"}` for one more column that the database returns after `columns`, or null. It has the value of the table's key for each row. The user did not ask for it, so a wrapper must keep it apart from `columns`, and its documentation must say not to show it.
- **`diagnostics`** is a list of `{"code", "message", "span"}`.
- **Positions** (`offset`, `span`, and `replace`) count UTF-16 units, like string indexes in JavaScript, Java, and C#. In a language that indexes strings differently, such as Go or Python, the wrapper must convert them.

## What a wrapper must do

1. **Reject every access rule that it does not fully understand.** This includes missing values, null values, and misspelled options. The core rejects incomplete messages, but it cannot see a condition that the wrapper dropped before sending.
2. **Make "all rows" an explicit choice** in its API. It must never be the result of leaving something out.
3. **Copy the application's access rules** when it receives them, so that a later change to a list or map has no effect.
4. **Pass the options of a column exactly, or reject them.** Never drop one, because the core would then read the wrong column, or read integers as dates in the database's own format. The same is true for the `key` of a table.
5. **Report the two kinds of error separately:** `configError` for the application, and `diagnostics` for the user.
6. **Pass `cases.json`** through its public API. `packages/node/test/cases.test.js` shows how. Add separate tests for mistakes that are specific to the language.
7. **Test the common database drivers,** because each one has its own rules for parameters.
8. **Include the files from `dist/`** in the published package: `kaycue.wasm`, `LICENSE`, `NOTICE`, and `THIRD_PARTY_LICENSES.txt`.

`cargo xtask dist` builds those files.
