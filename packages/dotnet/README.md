# KayCue for .NET

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a wrapper around the Rust core. The core is compiled to WebAssembly, and the [Wasmtime](https://www.nuget.org/packages/Wasmtime) package runs it.

## Install

You need .NET 10 or later. The Wasmtime package supports Windows, macOS, and Linux with glibc, each on x64 and ARM64. It has no files for Alpine Linux, which uses musl, or for 32-bit systems.

```bash
dotnet add package KayCue
```

### Build from the repository

The build needs [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the core from the root of the repository:

   ```bash
   cargo xtask dist
   ```

3. Build the package from the `packages/dotnet` directory:

   ```bash
   dotnet pack src/KayCue
   ```

4. In your application, add the `artifacts` directory as a package source, and add the package:

   ```bash
   dotnet nuget add source /path/to/KayCue/packages/dotnet/artifacts --name kaycue
   dotnet add package KayCue
   ```

People who use that package file do not need Rust.

## Use

```csharp
using KayCue;

// Create this once, when the application starts. All threads can share it.
var kaycue = new KayCueTranslator(new Dictionary<string, TableDefinition>
{
    ["Events"] = new(
        [
            ("tenant_id", ColumnType.Long), ("id", ColumnType.Long),
            ("level", ColumnType.String), ("created_at", ColumnType.DateTime),
        ],
        source: ["public", "events"]),
});

// Create this for each request, from the login session.
var user = kaycue.ForUser(
    new Dictionary<string, AccessRule>
    {
        ["Events"] = AccessRule.Where([("tenant_id", session.TenantId)], hide: ["tenant_id"]),
    },
    maxRows: 1000);

CompiledQuery query = user.Compile("Events | where level == 'error' | take 10", Dialect.Postgres);
```

`query.Sql` is the SQL text, and `query.Params` holds the values to bind, in order. Each value is a `bool`, `long`, `double`, or `string`.

### Run the query

[`Database.cs`](https://github.com/ndavrs/KayCue/blob/main/packages/dotnet/examples/Query/Database.cs) shows how to run a query with each driver. You can copy the method that you need. The database tests use the same file.

- **Npgsql:** Add one `NpgsqlParameter` without a name for each value.
- **MySqlConnector:** Add one `MySqlParameter` without a name for each value, and call `PrepareAsync` before you run the command. Otherwise, the driver inserts the values into the SQL text.
- **Microsoft.Data.Sqlite:** This driver cannot bind a plain `?`, so the example changes each one to `?1`, `?2`, and so on. Do not use `string.Replace` for this, because a column name can also contain a question mark.

### Set up the connection

For Postgres and MySQL, run `kaycue.SessionSetup(dialect)` each time you open a connection. It sets the time zone to UTC, and without it some date results are wrong. Once is not enough, because the connection pools of Npgsql and MySqlConnector remove the setting when a connection is closed. SQLite does not need this.

Also set a query timeout, because a valid query can still be slow. For Npgsql and MySqlConnector, set `CommandTimeout`. For Microsoft.Data.Sqlite, `CommandTimeout` does not stop a slow query, so the example calls `sqlite3_interrupt`.

### Windows

If the WebAssembly code inside KayCue ever crashes, KayCue throws an exception, and the next call works again. On Windows, .NET 9 and later turn on a protection called CET, which stops your whole application instead. No KQL query is known to cause such a crash. If your application must keep running even then, add this to its project file:

```xml
<PropertyGroup>
  <CETCompat>false</CETCompat>
</PropertyGroup>
```

CET makes some attacks on native code harder, and this setting turns it off for the whole application. Therefore, change it only if you need to. Microsoft describes it under [CET supported by default](https://learn.microsoft.com/dotnet/core/compatibility/interop/9.0/cet-support).

### Decide what users can read

A user can query only the tables that you list in `ForUser`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs one of these rules:

- `AccessRule.Where(...)` lists conditions that every row must meet. Users cannot remove them.
- `AccessRule.AllRows()` allows every row.

A value in a condition is a Boolean, an integer, a `double`, or a string. To match any value of a list, use `FilterValue.AnyOf([1, 2])`, or `FilterValue.AnyOf([.. ids])` for an existing list. An empty list matches no rows. Other types, such as `decimal`, `DateTime`, and enums, do not compile, so convert them first.

A mistake such as an unknown column, a null value, or an empty list of conditions throws a `KayCueConfigException`. KayCue never ignores the rule. Log this error, and do not show it to users.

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

If the database stores a `datetime` or `timespan` as an integer, declare its unit, which is `Seconds`, `Milliseconds`, or `Microseconds`. For a `datetime`, the number counts from 1970-01-01 UTC, like a Unix timestamp:

```csharp
new TableDefinition([
    ("created_at", ColumnType.DateTime, TimeUnit.Milliseconds),
    ("duration", ColumnType.TimeSpan, TimeUnit.Seconds),
])
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `datetime` looks like any other, and a `timespan` is always a whole number of microseconds.

If the database stores a `bool` as the text `true` or `false`, declare that with `Storage.Text`:

```csharp
new TableDefinition([new("failed", ColumnType.Bool, Storage: Storage.Text)])
```

Users then write `where failed`, and the results look like any other `bool`. Any other text, such as `TRUE`, makes a query that reads it fail. A condition such as `where failed` or `where not(failed)` only skips such a row, because it compares the stored text so that the database can use an index.

SQLite has no datetime type. KayCue reads text such as `2024-01-31`, `2024-01-31 10:30:00`, and `2024-01-31T10:30:00.5+05:30`, and treats it as UTC if it has no offset. Numbers, such as Unix timestamps, need a unit. If a query reads one without it, SQLite reports an "integer overflow" error, because it has no other way to report a bad value.

Some comparisons cannot use an index: `string`, `real`, and text `bool` columns on MySQL, and `real` columns and `datetime` columns without a unit on SQLite. For large tables, use a `long` column, or a `datetime` with a unit, in `Where`.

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

```csharp
new ColumnDefinition("input", ColumnType.Dynamic, Paths: new Dictionary<string, ColumnType>
{
    ["command"] = ColumnType.String,
    ["exit.code"] = ColumnType.Long,
    ["items[0].id"] = ColumnType.Long,
})
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `Source`, which is its name in the database:

```csharp
new TableDefinition([
    new("level", ColumnType.String, Source: "log_severity"),
    new("duration", ColumnType.TimeSpan, TimeUnit.Milliseconds, Source: "duration_ms"),
])
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the key of the table, every row has its value:

```csharp
new TableDefinition([("id", ColumnType.Long), ("name", ColumnType.String)], key: "id")
```

```csharp
var query = user.Compile("Runs | project name", Dialect.Sqlite);
// For each row, reader[query.Key.Name] is the id. Do not show it, because it is not in query.Columns.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `query.Key` is null. An access rule cannot hide the key.

### Read the results

`Compile` also returns `Columns`, which lists the name and KQL type of each result column. The drivers return some types in their own way:

- Npgsql returns datetimes as UTC `DateTime` values, and `bool` values as `bool`.
- MySqlConnector returns `bool` values as the integers 0 and 1. Set `DateTimeKind=Utc` in the connection string, because the `Kind` of its `DateTime` values is otherwise unspecified.
- Microsoft.Data.Sqlite returns datetimes as text such as `2024-01-31T10:30:00.000000Z`, and `bool` values as 0 or 1.

A `timespan` column contains a whole number of microseconds.

## Support an editor

KayCue does not include an editor, but it provides the data for one. All positions are C# string indexes, which are the same as JavaScript string indexes.

| Method | Returns |
|---|---|
| `user.Check(query)` | The errors, each with a `Code`, a `Message`, and a `Span` to underline |
| `user.Complete(query, offset)` | The suggestions at the cursor, and the text range that they replace |
| `user.Hover(query, offset)` | A description of the word at the cursor, or `null` |

If a query has errors, `Compile` throws a `KqlException` whose `Diagnostics` property has the same content as `Check`. An HTTP handler can return these to the frontend:

```csharp
try
{
    var query = user.Compile(request.Query, Dialect.Postgres);
    return Results.Ok(await Database.QueryPostgresAsync(connection, query));
}
catch (KqlException error)
{
    return Results.BadRequest(new { error.Diagnostics });
}
```

## Run the example

This runs a few queries on SQLite in memory, so it needs no database server. Run it in `packages/dotnet`, after `cargo xtask dist`:

```bash
dotnet run --project examples/Query
```

## Run the tests

Run these commands in `packages/dotnet`, after `cargo xtask dist`:

```bash
dotnet test --project tests/KayCue.Tests
```

The database tests also need a Postgres and a MySQL server. They create a table named `kaycue_dotnet_test`, and remove it at the end.

```bash
KAYCUE_POSTGRES_URL=postgres://user:pass@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:pass@127.0.0.1/db dotnet test --project tests/KayCue.DatabaseTests
```

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue/blob/main/README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates. Wasmtime is a separate package under the Apache License 2.0 with the LLVM exception.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
