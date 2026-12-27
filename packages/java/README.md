# KayCue for Java

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own JDBC driver.

It is a small wrapper around the Rust core. The core is compiled to WebAssembly, and the build translates that into Java classes. The package therefore contains no native code. You can also use it from Kotlin.

## Install

You need Java 17 or later. Add this to your application's `pom.xml`:

```xml
<dependency>
  <groupId>io.github.ndavrs</groupId>
  <artifactId>kaycue</artifactId>
  <version>0.2.0</version>
</dependency>
```

With Gradle, use `implementation("io.github.ndavrs:kaycue:0.2.0")`.

The package uses two libraries: [Endive](https://github.com/bytecodealliance/endive), which runs WebAssembly in Java, and [Gson](https://github.com/google/gson), which reads and writes JSON.

### Build from the repository

The build needs [Maven](https://maven.apache.org) and [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the core in the root of the repository:

   ```bash
   cargo xtask dist
   ```

3. Build the package in `packages/java`. This also puts it into Maven's local repository on your machine:

   ```bash
   mvn install
   ```

## Use

```java
import java.util.Map;
import kaycue.*;

// Create this once, when the application starts.
KayCue kaycue = new KayCue(Map.of("Events", new Table()
    .source("public", "events")
    .column("tenant_id", ColumnType.LONG)
    .column("id", ColumnType.LONG)
    .column("level", ColumnType.STRING)
    .column("created_at", ColumnType.DATETIME)));

// Create this for each request, from the login session.
UserQueries user = kaycue.forUser(
    Map.of("Events", Access.where("tenant_id", session.tenantId()).hide("tenant_id")),
    1000); // The most rows that any query can return. This is optional.

CompiledQuery query = user.compile("Events | where level == 'error' | take 10", Dialect.POSTGRES);
try (PreparedStatement statement = query.prepare(connection)) {
    statement.setQueryTimeout(5);
    try (ResultSet rows = statement.executeQuery()) {
        // ...
    }
}
```

In Kotlin:

```kotlin
val user = kaycue.forUser(mapOf("Events" to Access.where("tenant_id", tenantId).hide("tenant_id")), 1000)
```

A `KayCue` object and its `UserQueries` are safe to use from several threads. Calls on the same `KayCue` take turns.

The first `KayCue` takes a fraction of a second to start, because Java has to load the core. Create it when the application starts, and not during the first request.

### Run the query

`query.prepare(connection)` creates a `PreparedStatement` and binds the values. You run it and close it.

To do this yourself, use `query.jdbcSql()` and bind each value of `query.params()` in order with `setObject`. Do not pass `query.sql()` to the Postgres JDBC driver. It contains Postgres's own placeholders, such as `$1`, and JDBC accepts only `?`. `jdbcSql()` changes only the placeholders, and never text inside quotes. `query.sql()` is for drivers that use Postgres's own placeholders.

### Set up the connection

For Postgres and MySQL, run `kaycue.sessionSetup(dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this.

For MySQL Connector/J, also set these connection properties:

| Property | Reason |
|---|---|
| `useServerPrepStmts=true` | Binds the values on the server. Otherwise, the driver inserts them into the SQL text. |
| `processEscapeCodesForPrepStmts=false` | Leaves the SQL as it is. Otherwise, the driver changes column names that contain text such as `{fn now()}`. |
| `connectionTimeZone=UTC` | Reads datetimes as UTC, and not in the time zone of your application. |

Set a query timeout too, because a valid query can still be slow. `setQueryTimeout` works with the Postgres and MySQL drivers. The SQLite driver does not stop a running query with it. Call `statement.cancel()` from another thread instead.

[`Database.java`](https://github.com/ndavrs/KayCue/blob/main/packages/java/src/test/java/example/Database.java) shows the setup for all three drivers.

### Decide what users can read

A user can query only the tables that you list in `forUser`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs an `Access` rule, which starts with one of these:

- `Access.where(column, value)` allows only the rows that match. Users cannot remove this condition.
- `Access.whereIn(column, values)` allows the rows that match any of the values. An empty collection allows no rows.
- `Access.allRows()` allows every row.

`and` and `andIn` add more conditions, and every condition must match. These methods change the rule, so create a new `Access` for each user.

A value can be a `Boolean`, a `String`, any integer type up to `BigInteger`, a `Double`, or a `Float`. A `real` column accepts integers too.

A mistake such as an unknown column or a null value throws a `KayCueConfigException`. KayCue never ignores the rule. Log this exception, and do not show it to users.

Treat these rules as one layer of protection. A user may learn something about hidden rows from query timing or from errors such as an overflow. Therefore, do not show raw database errors to users, and add the database's own row-level security if your users may be hostile.

### Choose column types

| `ColumnType` | Postgres | MySQL | SQLite |
|---|---|---|---|
| `BOOL` | `boolean` | `TINYINT(1)`, `BIT(1)` | `INTEGER` holding 0 or 1 |
| `BOOL` stored as text | any text type holding `true` or `false` | the same | `TEXT` holding `true` or `false` |
| `LONG` | `smallint`, `integer`, `bigint` | signed integer types | `INTEGER` |
| `REAL` | any numeric type | any numeric type | `REAL`, `NUMERIC` |
| `STRING` | `text`, `varchar`, `char` | any text type | `TEXT` |
| `DATETIME` | `timestamptz`, or `timestamp` holding UTC | `TIMESTAMP`, or `DATETIME` holding UTC | `TEXT` holding ISO 8601 dates |
| `DATETIME` with a unit | any signed integer type | the same | the same |
| `TIMESPAN`, always with a unit | any signed integer type | the same | the same |
| `DYNAMIC` | `jsonb`, `json` | `JSON` | `TEXT` holding JSON |

If the database stores a `DATETIME` or `TIMESPAN` as an integer, declare its unit, which is `SECONDS`, `MILLISECONDS`, or `MICROSECONDS`. For a `DATETIME`, the number counts from 1970-01-01 UTC, like a Unix timestamp:

```java
new Table()
    .column("created_at", ColumnType.DATETIME, TimeUnit.MILLISECONDS)
    .column("duration", ColumnType.TIMESPAN, TimeUnit.SECONDS)
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `DATETIME` looks like any other, and a `TIMESPAN` is always a whole number of microseconds.

If the database stores a `BOOL` as the text `true` or `false`, declare that with `Storage.TEXT`:

```java
new Table().column("failed", ColumnType.BOOL, Storage.TEXT)
```

Users then write `where failed`, and the results look like any other `BOOL`. Any other text, such as `TRUE`, makes a query that reads it fail. A condition such as `where failed` or `where not(failed)` only skips such a row, because it compares the stored text so that the database can use an index.

SQLite has no datetime type. The [Node.js README](https://github.com/ndavrs/KayCue/blob/main/packages/node/README.md#choose-column-types) describes the text that KayCue reads as a datetime, and which comparisons cannot use an index.

### Query JSON

Users read the parts of a `DYNAMIC` column with paths, and convert them with `tostring()`, `tolong()`, `toreal()`, or `tobool()`:

```kusto
Events | where input.command contains 'ls' and tolong(input['exit code']) > 0 | project input.args[0]
```

- Comparing a part with text or a Boolean, such as `input.kind == 'x'`, and text operators such as `contains` need no conversion. Text that looks like a number, a date, or another JSON value does, for example `tostring(input.code) == '5'`.
- A part that does not exist is null, and so is a value that cannot be converted.
- A `DYNAMIC` result is JSON text. Every database returns the same JSON value, but the order of the keys, the spaces, and the form of some numbers differ.
- An object must not contain a key twice, because the databases read different values then.
- Some conversions make the query fail, because Kusto's documentation does not define their result. Examples are `tostring()` of an object, and `tolong()` of `1.5`.
- SQLite needs version 3.38 for this. A `DYNAMIC` column cannot be used in a row filter.

If you know which paths the values usually have, declare them. Autocomplete then suggests them, and hover shows their types:

```java
new Table()
    .column("input", ColumnType.DYNAMIC)
    .path("input", "command", ColumnType.STRING)
    .path("input", "exit.code", ColumnType.LONG)
    .path("input", "items[0].id", ColumnType.LONG)
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a source name, which is its name in the database:

```java
new Table()
    .column("level", ColumnType.STRING, "log_severity")
    .column("duration", ColumnType.TIMESPAN, TimeUnit.MILLISECONDS, "duration_ms")
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the key of the table, every row has its value:

```java
new Table().column("id", ColumnType.LONG).column("name", ColumnType.STRING).key("id")
```

```java
CompiledQuery query = user.compile("Runs | project name", Dialect.SQLITE);
// For each row, resultSet.getLong(query.key().name()) is the id. Do not show it, because it is not in query.columns().
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `query.key()` is null. An access rule cannot hide the key.

### Read the results

`query.columns()` lists the name and type of each result column. These methods of `ResultSet` work with the drivers:

| `ColumnType` | Postgres and MySQL | SQLite |
|---|---|---|
| `BOOL` | `getBoolean` | `getBoolean` |
| `LONG` | `getLong` | `getLong` |
| `REAL` | `getDouble` | `getDouble` |
| `STRING` | `getString` | `getString` |
| `DATETIME` | `getObject(i, OffsetDateTime.class)` | `Instant.parse(getString(i))` |
| `TIMESPAN` | `getLong`, in microseconds | `getLong`, in microseconds |

`getLong`, `getDouble`, and `getBoolean` return 0 or false for null, so call `wasNull` after them. `getObject` without a class returns different Java types for each driver. For example, SQLite returns an `Integer` for a small `LONG`, and MySQL returns an `Integer` for a `BOOL`.

## Support an editor

KayCue does not include an editor, but it provides the data for one. All positions are Java string indexes, which are the same as in JavaScript.

| Method | Returns |
|---|---|
| `user.check(query)` | The errors, each with a `code`, a `message`, and a `span` to underline |
| `user.complete(query, offset)` | The suggestions at the cursor, and the text range that they replace |
| `user.hover(query, offset)` | A description of the word at the cursor, or an empty `Optional` |

If a query has errors, `compile` throws a `KqlException`. Its `diagnostics()` method returns the same list as `check`, which an HTTP handler can send to the frontend. Limit the length of the queries that you accept, because long ones take longer to check.

## Run the example and the tests

Run these commands in `packages/java`, after `cargo xtask dist`.

[`Query.java`](https://github.com/ndavrs/KayCue/blob/main/packages/java/src/test/java/example/Query.java) is a short, complete example. It uses SQLite in memory:

```bash
mvn -q test-compile exec:java
```

To use another database, set `DATABASE_URL` to an address such as `postgres://user:password@127.0.0.1/database` or `mysql://user:password@127.0.0.1/database`. The example creates the table `kaycue_java_example`, and removes it at the end.

The unit tests need no database server:

```bash
mvn test
```

The database tests use the table `kaycue_java_test`:

```bash
KAYCUE_POSTGRES_URL=postgres://user:pass@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:pass@127.0.0.1/db mvn test -Pdatabases
```

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue/blob/main/README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `META-INF/THIRD_PARTY_LICENSES.txt` inside the package. The compiled classes in `kaycue.internal` include a small part of Endive, which is also available under the Apache License 2.0, as is Gson.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
