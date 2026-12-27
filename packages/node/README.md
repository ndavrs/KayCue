# KayCue for Node.js

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a wrapper around the Rust core. The core is compiled to WebAssembly, so the same package works on every operating system that Node.js supports.

## Install

You need Node.js 20 or later.

```bash
npm install kaycue
```

### Build from the repository

The build needs [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the package from the `packages/node` directory:

   ```bash
   npm pack
   ```

3. Install the resulting file in your application:

   ```bash
   npm install /path/to/KayCue/packages/node/kaycue-0.2.0.tgz
   ```

People who install that file do not need Rust.

## Use

```js
import { KayCue, KqlError } from "kaycue";

// Create this once, when the application starts.
const kaycue = new KayCue({
  tables: {
    Events: {
      source: ["public", "events"],
      columns: { tenant_id: "long", id: "long", level: "string", created_at: "datetime" },
    },
  },
});

// Create this for each request, from the login session.
const user = kaycue.forUser({
  tables: { Events: { where: { tenant_id: session.tenantId }, hide: ["tenant_id"] } },
  maxRows: 1000,
});

const { sql, params } = user.compile("Events | where level == 'error' | take 10", "postgres");
const { rows } = await pool.query(sql, params);
```

### Set up the connection

For Postgres and MySQL, run `kaycue.sessionSetup(dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this. Also set a query timeout, because a valid query can still be slow. [`examples/database.js`](https://github.com/ndavrs/KayCue/blob/main/packages/node/examples/database.js) shows the setup for `pg`, `mysql2`, and the SQLite module that is built into Node.js 22.13 and later. That module cannot stop a slow query, and it blocks Node.js while a query runs.

With `mysql2`, use `execute` and not `query`, so that the values are bound and never inserted into the SQL text. Also set `timezone: "Z"`, because `mysql2` otherwise reads datetimes in the server's local time zone.

### Decide what users can read

A user can query only the tables that you list in `forUser`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs exactly one of these options:

- `where` lists conditions that every row must meet. Users cannot remove them. An array matches any of its values.
- `allRows: true` allows every row.

A mistake such as an unknown column, a misspelled option, or an `undefined` value throws a `KayCueConfigError`. KayCue never ignores the rule. Log this error, and do not show it to users.

Treat these rules as one layer of protection. A user may learn something about hidden rows from query timing or from errors such as an overflow. Therefore, do not show raw database errors to users, and add the database's own row-level security if your users may be hostile.

### Choose column types

| Type | Postgres | MySQL | SQLite |
|---|---|---|---|
| `bool` | `boolean` | `TINYINT(1)`, `BIT(1)` | `INTEGER` holding 0 or 1 |
| `bool` stored as text | any text type holding `true` or `false` | the same | `TEXT` holding `true` or `false` |
| `long` | `smallint`, `integer`, `bigint` | signed integer types | `INTEGER` |
| `real` | any numeric type | any numeric type | `REAL`, `NUMERIC` |
| `string` | `text`, `varchar`, `char` | any text type | `TEXT` |
| `datetime` | `timestamptz`, or `timestamp` holding UTC | `TIMESTAMP`, or `DATETIME` holding UTC | `TEXT` holding ISO 8601 dates |
| `datetime` with a unit | any signed integer type | the same | the same |
| `timespan`, always with a unit | any signed integer type | the same | the same |
| `dynamic` | `jsonb`, `json` | `JSON` | `TEXT` holding JSON |

If the database stores a `datetime` or `timespan` as an integer, declare its unit, which is `seconds`, `milliseconds`, or `microseconds`. For a `datetime`, the number counts from 1970-01-01 UTC, like a Unix timestamp:

```js
columns: {
  created_at: { type: "datetime", unit: "milliseconds" },
  duration: { type: "timespan", unit: "seconds" },
}
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `datetime` looks like any other, and a `timespan` is always a whole number of microseconds.

If the database stores a `bool` as the text `true` or `false`, declare that with `storage: "text"`:

```js
columns: { failed: { type: "bool", storage: "text" } }
```

Users then write `where failed`, and the results look like any other `bool`. Any other text, such as `TRUE`, makes a query that reads it fail. A condition such as `where failed` or `where not(failed)` only skips such a row, because it compares the stored text so that the database can use an index.

SQLite has no datetime type. KayCue reads text such as `2024-01-31`, `2024-01-31 10:30:00`, and `2024-01-31T10:30:00.5+05:30`, and treats it as UTC if it has no offset. Numbers, such as Unix timestamps, need a unit. If a query reads one without it, SQLite reports an "integer overflow" error, because it has no other way to report a bad value.

Some comparisons cannot use an index: `string`, `real`, and text `bool` columns on MySQL, and `real` columns and `datetime` columns without a unit on SQLite. For large tables, use a `long` column, or a `datetime` with a unit, in `where`.

### Query JSON

Users read the parts of a `dynamic` column with paths, and convert them with `tostring()`, `tolong()`, `toreal()`, or `tobool()`:

```kusto
Events | where input.command contains 'ls' and tolong(input['exit code']) > 0 | project input.args[0]
```

- Comparing a part with text or a Boolean, such as `input.kind == 'x'`, and text operators such as `contains` need no conversion. Text that looks like a number, a date, or another JSON value does, for example `tostring(input.code) == '5'`.
- A part that does not exist is null, and so is a value that cannot be converted.
- A `dynamic` result is JSON text. Every database returns the same JSON value, but the order of the keys, the spaces, and the form of some numbers differ.
- An object must not contain a key twice, because the databases read different values then.
- Some conversions make the query fail, because Kusto's documentation does not define their result. Examples are `tostring()` of an object, and `tolong()` of `1.5`.
- SQLite needs version 3.38 for this. A `dynamic` column cannot be used in a row filter.

If you know which paths the values usually have, declare them. Autocomplete then suggests them, and hover shows their types:

```js
input: {
  type: "dynamic",
  paths: { command: "string", "exit.code": "long", "items[0].id": "long" },
}
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `source`, which is its name in the database:

```js
columns: {
  level: { type: "string", source: "log_severity" },
  duration: { type: "timespan", unit: "milliseconds", source: "duration_ms" },
}
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the `key` of the table, every row has its value:

```js
Runs: {
  columns: { id: "long", name: "string" },
  key: "id",
}
```

```js
const { sql, params, columns, key } = user.compile("Runs | project name", "sqlite");
// For each row, row[key.name] is the id. Do not show it, because it is not in `columns`.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `key` is null. An access rule cannot hide the key.

### Read the results

`compile` also returns `columns`, which lists the name and KQL type of each result column. The drivers return some types in their own way:

- `pg` returns `bigint` values as strings, because a JavaScript number cannot hold all of them.
- `mysql2` returns `bool` values as 0 or 1.
- Both return datetimes as `Date` objects, which drop everything smaller than a millisecond.
- SQLite returns datetimes as text such as `2024-01-31T10:30:00.000000Z`, and `bool` values as 0 or 1. The built-in module throws an error for integers that a JavaScript number cannot hold, unless you call `setReadBigInts(true)` on the statement.

## Support an editor

KayCue does not include an editor, but it provides the data for one. All positions are JavaScript string indexes.

| Method | Returns |
|---|---|
| `user.check(query)` | The errors, each with a `code`, a `message`, and a `span` to underline |
| `user.complete(query, offset)` | The suggestions at the cursor, and the text range that they replace |
| `user.hover(query, offset)` | A description of the word at the cursor, or `null` |

If a query has errors, `compile` throws a `KqlError` whose `diagnostics` property has the same content as `check`. An HTTP handler can return these to the frontend:

```js
try {
  const { sql, params } = user.compile(request.body.query, "postgres");
  response.json((await pool.query(sql, params)).rows);
} catch (error) {
  if (!(error instanceof KqlError)) throw error;
  response.status(400).json({ diagnostics: error.diagnostics });
}
```

## Run the examples

Run these commands in `packages/node`. The examples use SQLite in memory by default, so they need no database server, but they do need Node.js 22.13 or later.

```bash
npm install
```

```bash
npm run build
```

### Playground

The playground is a web page with a query editor. It shows suggestions while you type, underlines errors, and explains the word under the mouse. It also shows the generated SQL.

```bash
npm run example
```

Then open <http://localhost:3000>. [`server.js`](https://github.com/ndavrs/KayCue/blob/main/packages/node/examples/playground/server.js) shows how a backend uses KayCue, and [`index.html`](https://github.com/ndavrs/KayCue/blob/main/packages/node/examples/playground/index.html) shows how an editor uses the suggestions. The page lets you choose a tenant to show the effect of the access rules. A real application must take the tenant from the login session.

### Script

This runs a few queries in the terminal. [`query.js`](https://github.com/ndavrs/KayCue/blob/main/packages/node/examples/query.js) is the shortest complete example.

```bash
npm run example:script
```

### Other databases

Set `DATABASE_URL` to use another database with either example. They create tables whose names start with `kaycue_`, and remove them at the end.

- For a SQLite file, use an address such as `sqlite:data.db`.
- For Postgres, use `postgres://user:password@127.0.0.1/database`.
- For MySQL, use `mysql://user:password@127.0.0.1/database`. If the server is on your own machine and does not use TLS, add `?allowPublicKeyRetrieval=true`. Do not use that option over a network.

In the Windows Command Prompt, set the variable first:

```bat
set "DATABASE_URL=sqlite:data.db"
npm run example
```

On macOS and Linux:

```bash
DATABASE_URL=sqlite:data.db npm run example
```

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue/blob/main/README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
