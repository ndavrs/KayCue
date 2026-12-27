# KayCue for Go

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a wrapper around the Rust core, which is compiled to WebAssembly. [wazero](https://wazero.io) runs it inside your Go program, so you do not need cgo or a separate process.

## Install

You need Go 1.25 or later.

```bash
go get github.com/ndavrs/KayCue/packages/go@latest
```

Use a released version. Branches such as `main` do not contain the built WebAssembly file, so `go get` with `@main` does not work.

### Build from the repository

The build needs [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the WebAssembly file and the license files in the root of the repository:

   ```bash
   cargo xtask dist
   ```

3. Copy them into this package. Run this in `packages/go`:

   ```bash
   go generate
   ```

4. Point your application at the checkout. Run these in your application's directory:

   ```bash
   go mod edit -replace github.com/ndavrs/KayCue/packages/go=/path/to/KayCue/packages/go
   go get github.com/ndavrs/KayCue/packages/go
   ```

If Go reports `pattern kaycue.wasm: no matching files found`, steps 2 and 3 are missing. Repeat them after each update of the checkout.

The WebAssembly file becomes part of your program, so your users need no other files. If you distribute your program, include `LICENSE`, `NOTICE`, and `THIRD_PARTY_LICENSES.txt` from this directory, and the licenses of its Go dependencies.

## Use

```go
import "github.com/ndavrs/KayCue/packages/go"

// Create this once, when the application starts.
k, err := kaycue.New(map[string]kaycue.Table{
	"Events": {
		Source: []string{"public", "events"},
		Columns: []kaycue.Column{
			{Name: "tenant_id", Type: kaycue.Long},
			{Name: "id", Type: kaycue.Long},
			{Name: "level", Type: kaycue.String},
			{Name: "created_at", Type: kaycue.DateTime},
		},
	},
})

// Create this for each request, from the login session.
user, err := k.ForUser(map[string]kaycue.AccessRule{
	"Events": kaycue.Where(kaycue.Equals("tenant_id", session.TenantID)).Hide("tenant_id"),
}, kaycue.MaxRows(1000))

query, err := user.Compile("Events | where level == 'error' | take 10", kaycue.Postgres)
rows, err := db.QueryContext(ctx, query.SQL, query.Params...)
```

Check every `err`, which this example leaves out.

All objects are safe to share between goroutines. A `KayCue` runs as many calls at once as `GOMAXPROCS` allows, and further calls wait. Each of these needs about 1.2 MiB of memory, or more after a large query. The first `New` in a program also compiles the WebAssembly file, which takes a fraction of a second. You do not have to close a `KayCue`.

wazero compiles to machine code on common systems with an amd64 or arm64 processor. On others, it uses an interpreter, which gives the same results but is much slower.

### Set up the connection

For Postgres and MySQL, run the statement from `k.SessionSetup(dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this. Because `database/sql` opens connections by itself, running the statement once on a `*sql.DB` is not enough. [`examples/database/database.go`](examples/database/database.go) shows the setup for each driver.

Also set a query timeout, because a valid query can still be slow. The server must enforce it, because a query can continue on the server after a Go context ends.

- **`pgx`**: run the statement in `stdlib.OptionAfterConnect`, or in `AfterConnect` for a `pgxpool`. Set `statement_timeout` in `RuntimeParams`.
- **`go-sql-driver/mysql`**: wrap the driver's `Connector`, as the example shows. Set `ParseTime` to true and keep `Loc` at UTC, so that datetimes are `time.Time` values. Set `max_execution_time` in `Params`. Keep `InterpolateParams` off, so that the values are bound and never inserted into the SQL text.
- **`modernc.org/sqlite`**: it has no timeout setting, but it stops a query when its context ends. Use `QueryContext` and `context.WithTimeout`. For a database in memory, also call `SetMaxOpenConns(1)`, because each connection has its own database.

Pass `query.Params...` in order. No driver needs any other conversion.

### Decide what users can read

A user can query only the tables that you list in `ForUser`. Every other table, and every column in `Hide`, looks as if it does not exist.

Each table needs one of these rules:

- `kaycue.Where(...)` lists conditions that every row must meet. Users cannot remove them. `kaycue.Equals(column, value)` compares with one value, and `kaycue.In(column, values)` matches any value of a slice. An empty or nil slice matches no rows.
- `kaycue.AllRows()` allows every row.

A mistake, such as an unknown column or a nil value, returns a `*kaycue.ConfigError`. KayCue never ignores the rule. Log this error, and do not show it to users. These are also mistakes:

- The zero value `kaycue.AccessRule{}`, and `Where()` without conditions.
- A pointer, `[]byte`, `time.Time`, `time.Duration`, or any type that implements `driver.Valuer`, such as `sql.NullInt64`. Convert it to a basic type first.
- A `NaN` or infinite number, an integer that does not fit in an `int64`, and text that is not valid UTF-8.
- A value of the wrong type. A `long` column needs a whole number, and a `real` column accepts any number.

Types that you define from a basic type, such as `type TenantID int64`, work.

Treat these rules as one layer of protection. A user may learn something about hidden rows from query timing or from errors such as an overflow. Therefore, do not show raw database errors to users, and add the database's own row-level security if your users may be hostile.

### Choose column types

| Type | Postgres | MySQL | SQLite |
|---|---|---|---|
| `Bool` | `boolean` | `TINYINT(1)`, `BIT(1)` | `INTEGER` holding 0 or 1 |
| `Bool` stored as text | any text type holding `true` or `false` | the same | `TEXT` holding `true` or `false` |
| `Long` | `smallint`, `integer`, `bigint` | signed integer types | `INTEGER` |
| `Real` | any numeric type | any numeric type | `REAL`, `NUMERIC` |
| `String` | `text`, `varchar`, `char` | any text type | `TEXT` |
| `DateTime` | `timestamptz`, or `timestamp` holding UTC | `TIMESTAMP`, or `DATETIME` holding UTC | `TEXT` holding ISO 8601 dates |
| `DateTime` with a unit | any signed integer type | the same | the same |
| `Timespan`, always with a unit | any signed integer type | the same | the same |
| `Dynamic` | `jsonb`, `json` | `JSON` | `TEXT` holding JSON |

If the database stores a `DateTime` or `Timespan` as an integer, declare its unit, which is `Seconds`, `Milliseconds`, or `Microseconds`. For a `DateTime`, the number counts from 1970-01-01 UTC, like a Unix timestamp:

```go
Columns: []kaycue.Column{
	{Name: "created_at", Type: kaycue.DateTime, Unit: kaycue.Milliseconds},
	{Name: "duration", Type: kaycue.Timespan, Unit: kaycue.Seconds},
}
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `DateTime` looks like any other, and a `Timespan` is always a whole number of microseconds.

If the database stores a `Bool` as the text `true` or `false`, declare that with `Storage: kaycue.Text`:

```go
Columns: []kaycue.Column{{Name: "failed", Type: kaycue.Bool, Storage: kaycue.Text}}
```

Users then write `where failed`, and the results look like any other `Bool`. Any other text, such as `TRUE`, makes a query that reads it fail. A condition such as `where failed` or `where not(failed)` only skips such a row, because it compares the stored text so that the database can use an index.

SQLite has no datetime type. KayCue reads text such as `2024-01-31`, `2024-01-31 10:30:00`, and `2024-01-31T10:30:00.5+05:30`, and treats it as UTC if it has no offset. Numbers, such as Unix timestamps, need a unit. If a query reads one without it, SQLite reports an "integer overflow" error, because it has no other way to report a bad value.

Some comparisons cannot use an index: `String`, `Real`, and text `Bool` columns on MySQL, and `Real` columns and `DateTime` columns without a unit on SQLite. For large tables, use a `Long` column, or a `DateTime` with a unit, in `Where`.

### Query JSON

Users read the parts of a `Dynamic` column with paths, and convert them with `tostring()`, `tolong()`, `toreal()`, or `tobool()`:

```kusto
Events | where input.command contains 'ls' and tolong(input['exit code']) > 0 | project input.args[0]
```

- Comparing a part with text or a Boolean, such as `input.kind == 'x'`, and text operators such as `contains` need no conversion. Text that looks like a number, a date, or another JSON value does, for example `tostring(input.code) == '5'`.
- A part that does not exist is null, and so is a value that cannot be converted.
- A `Dynamic` result is JSON text. Every database returns the same JSON value, but the order of the keys, the spaces, and the form of some numbers differ.
- An object must not contain a key twice, because the databases read different values then.
- Some conversions make the query fail, because Kusto's documentation does not define their result. Examples are `tostring()` of an object, and `tolong()` of `1.5`.
- SQLite needs version 3.38 for this. A `Dynamic` column cannot be used in a row filter.

If you know which paths the values usually have, declare them. Autocomplete then suggests them, and hover shows their types:

```go
kaycue.Table{
	Columns: []kaycue.Column{{Name: "input", Type: kaycue.Dynamic}},
	Paths: []kaycue.KnownPath{
		{Column: "input", Path: "command", Type: kaycue.String},
		{Column: "input", Path: "exit.code", Type: kaycue.Long},
		{Column: "input", Path: "items[0].id", Type: kaycue.Long},
	},
}
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `Source`, which is its name in the database:

```go
Columns: []kaycue.Column{
	{Name: "level", Type: kaycue.String, Source: "log_severity"},
	{Name: "duration", Type: kaycue.Timespan, Unit: kaycue.Milliseconds, Source: "duration_ms"},
}
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the `Key` of the table, every row has its value:

```go
"Runs": {
	Columns: []kaycue.Column{{Name: "id", Type: kaycue.Long}, {Name: "name", Type: kaycue.String}},
	Key:     "id",
}
```

```go
query, err := user.Compile("Runs | project name", kaycue.SQLite)
// Each row has the id as one more value after query.Columns. Scan it too, but do not show it.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `query.Key` is nil. An access rule cannot hide the key.

### Read the results

`Compile` also returns `Columns`, which lists the name and KQL type of each result column. Scan them into these Go types. Any column can be null, so use `sql.Null[T]` or a pointer where that can happen.

| KQL type | Go type |
|---|---|
| `bool` | `bool` |
| `long` | `int64` |
| `real` | `float64` |
| `string` | `string` |
| `datetime` | `time.Time`, but `string` with SQLite |
| `timespan` | `int64`, a number of microseconds |

SQLite returns datetimes as text such as `2024-01-31T10:30:00.000000Z`, which `time.Parse(time.RFC3339Nano, text)` reads. `pgx` can return a `time.Time` in the local time zone of your program. It is the same moment, and `UTC()` converts it.

## Support an editor

KayCue does not include an editor, but it provides the data for one.

| Method | Returns |
|---|---|
| `user.Check(query)` | The errors, each with a `Code`, a `Message`, and a `Span` to underline |
| `user.Complete(query, offset)` | The suggestions at the cursor, and the text range that they replace |
| `user.Hover(query, offset)` | A description of the word at the cursor, or nil |

If a query has errors, `Compile` returns a `*kaycue.KQLError` whose `Diagnostics` field has the same content as `Check`.

All positions are byte offsets, so `query[span.Start:span.End]` is the marked text. **An editor in a browser counts in UTF-16 units instead**, and the two differ after any character that is not ASCII. Convert its cursor position with `kaycue.ByteOffset`, and convert each span that you send to it with `kaycue.UTF16Offset`:

```go
query, err := user.Compile(text, kaycue.Postgres)
var kqlError *kaycue.KQLError
if errors.As(err, &kqlError) {
	for i := range kqlError.Diagnostics {
		span := &kqlError.Diagnostics[i].Span
		span.Start = kaycue.UTF16Offset(text, span.Start)
		span.End = kaycue.UTF16Offset(text, span.End)
	}
	w.WriteHeader(http.StatusBadRequest)
	json.NewEncoder(w).Encode(map[string]any{"diagnostics": kqlError.Diagnostics})
	return
}
```

## Run the example

[`examples/query/main.go`](examples/query/main.go) runs a few queries in the terminal. It uses SQLite in memory by default, so it needs no database server. First do steps 1 to 3 of the installation, and then run this in `packages/go/examples`:

```bash
go run ./query
```

Set `DATABASE_URL` to use another database, such as `sqlite:data.db`, `postgres://user:password@127.0.0.1/database`, or `mysql://user:password@127.0.0.1/database`. The example creates the table `kaycue_example`, and removes it at the end.

## Run the tests

Run the tests that need no database in `packages/go`:

```bash
go test ./...
```

The database tests are in the separate module `packages/go/examples`, so that your application does not get their drivers. Run them there. They create the table `kaycue_go_test`, and remove it at the end:

```bash
KAYCUE_POSTGRES_URL=postgres://user:pass@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:pass@127.0.0.1/db go test ./...
```

## Supported KQL

See the [main README](../../README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
