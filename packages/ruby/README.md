# KayCue for Ruby

This gem lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a small wrapper around the Rust core. The core is compiled to WebAssembly, and the [`wasmtime`](https://rubygems.org/gems/wasmtime) gem runs it.

## Install

You need Ruby 3.3 or later. The `wasmtime` gem has precompiled versions for Linux (x86-64 and ARM), macOS (Intel and Apple silicon), and Windows (x86-64, and ARM with Ruby 3.4 or later). On other platforms, it needs Rust.

```bash
gem install kaycue
```

### Build from the repository

The build needs [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the gem from the `packages/ruby` directory:

   ```bash
   bundle install
   ```

   ```bash
   bundle exec rake build
   ```

3. Install the resulting file:

   ```bash
   gem install /path/to/KayCue/packages/ruby/kaycue-0.2.0.gem
   ```

People who install that file do not need Rust.

## Use

```ruby
require "kaycue"

# Create this once, when the application starts.
SCHEMA = KayCue::Schema.new(
  tables: {
    Events: {
      source: ["public", "events"],
      columns: { tenant_id: :long, id: :long, level: :string, created_at: :datetime },
    },
  },
)

# Create this for each request, from the login session.
user = SCHEMA.for_user(
  tables: { Events: { where: { tenant_id: session.tenant_id }, hide: [:tenant_id] } },
  max_rows: 1000,
)

query = user.compile("Events | where level == 'error' | take 10", "postgres")
rows = connection.exec_params(query.sql, query.params).to_a
```

Threads can share these objects. The first `Schema` takes a fraction of a second to create, because it loads the WebAssembly file.

### Run the SQL

Pass `query.sql` and `query.params` to your driver without changes. Never insert the values into the SQL text.

| Library | Call |
|---|---|
| `pg` | `connection.exec_params(query.sql, query.params)` |
| `mysql2` | `connection.prepare(query.sql).execute(*query.params)` |
| `sqlite3` | `database.execute(query.sql, query.params)` |
| Active Record | `connection.select_all(query.sql, "KQL", query.params)` |

The `trilogy` gem cannot bind values, so do not use it with KayCue.

### Set up the connection

For Postgres and MySQL, run `SCHEMA.session_setup(dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this. Also set a query timeout, because a valid query can still be slow. [`examples/database.rb`](https://github.com/ndavrs/KayCue/blob/main/packages/ruby/examples/database.rb) shows the setup for each driver:

- With `pg`, set `client_encoding` to `UTF8`, and use `PG::BasicTypeMapForResults`. Otherwise, every result is a `String`.
- With `mysql2`, set `encoding` to `utf8mb4`, and both `database_timezone` and `application_timezone` to `:utc`. Otherwise, it reads datetimes in the server's local time zone.
- With `sqlite3`, set `statement_timeout`.

Active Record already uses UTC for Postgres. For MySQL, set the time zone in `config/database.yml`. The same place can hold the timeout, in milliseconds:

```yaml
# MySQL
variables:
  time_zone: "+00:00"
  max_execution_time: 5000
```

```yaml
# Postgres
variables:
  statement_timeout: 5000
```

### Decide what users can read

A user can query only the tables that you list in `for_user`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs exactly one of these options:

- `where` lists conditions that every row must meet. Users cannot remove them. An array matches any of its values, and an empty array matches no rows.
- `all_rows: true` allows every row.

Keys can be symbols or strings. A value must be `true`, `false`, an `Integer`, a finite `Float`, or a `String`. Convert other types first, such as `BigDecimal`, `Symbol`, and `Set`. For a `real` column, use a `Float`.

A mistake such as an unknown column, a misspelled option, or a `nil` value raises a `KayCue::ConfigError`. A missing or unknown keyword argument raises Ruby's `ArgumentError`. KayCue never ignores the rule. Log these errors, and do not show them to users.

For no row limit, leave out `max_rows`. `max_rows: nil` is an error, because the limit could be missing by mistake.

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

```ruby
columns: {
  created_at: { type: :datetime, unit: :milliseconds },
  duration: { type: :timespan, unit: :seconds },
}
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `datetime` looks like any other, and a `timespan` is always a whole number of microseconds.

If the database stores a `bool` as the text `true` or `false`, declare that with `storage: :text`:

```ruby
columns: { failed: { type: :bool, storage: :text } }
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

```ruby
input: {
  type: :dynamic,
  paths: { "command" => :string, "exit.code" => :long, "items[0].id" => :long },
}
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `source`, which is its name in the database:

```ruby
columns: {
  level: { type: :string, source: :log_severity },
  duration: { type: :timespan, unit: :milliseconds, source: :duration_ms },
}
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the `key` of the table, every row has its value:

```ruby
Runs: {
  columns: { id: :long, name: :string },
  key: :id,
}
```

```ruby
query = user.compile("Runs | project name", "sqlite")
# For each row, row[query.key.name] is the id. Do not show it, because it is not in query.columns.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `query.key` is `nil`. An access rule cannot hide the key.

### Read the results

`compile` also returns `columns`, which lists the name and KQL type of each result column. With the setup above, the drivers return these types:

| Type | `pg` | `mysql2` | `sqlite3` |
|---|---|---|---|
| `bool` | `true` or `false` | 1 or 0, even with `cast_booleans` | 1 or 0 |
| `long` | `Integer` | `Integer` | `Integer` |
| `real` | `Float` | `Float` | `Float` |
| `string` | `String` | `String` | `String` |
| `datetime` | `Time` | `Time` | `String`, such as `2024-01-31T10:30:00.000000Z` |

## Support an editor

KayCue does not include an editor, but it provides the data for one.

| Method | Returns |
|---|---|
| `user.check(query)` | The errors, each with a `code`, a `message`, and a `span` to underline |
| `user.complete(query, offset)` | The suggestions at the cursor, and the text range that they `replace` |
| `user.hover(query, offset)` | A description of the word at the cursor, or `nil` |

If a query has errors, `compile` raises a `KayCue::KqlError` whose `diagnostics` method returns the same errors as `check`. The query must be in UTF-8, or in an encoding that Ruby can convert to it.

### Positions

An offset is a Ruby string index. A range such as `span` is a Ruby `Range`, so `query[error.span]` is the text to underline.

JavaScript counts differently: a character such as an emoji takes two places in a JavaScript string. If your editor runs in a browser, convert the positions there:

```js
// A JavaScript string index to a Ruby one, and back.
const toRuby = (text, index) => [...text.slice(0, index)].length;
const fromRuby = (text, index) => [...text].slice(0, index).join("").length;
```

Send the two ends of a range as separate numbers. For example, an HTTP handler can return the errors to the frontend like this:

```ruby
rescue KayCue::KqlError => e
  errors = e.diagnostics.map do |error|
    { code: error.code, message: error.message, start: error.span.begin, end: error.span.end }
  end
  render json: { diagnostics: errors }, status: :bad_request
```

## Run the example

[`query.rb`](https://github.com/ndavrs/KayCue/blob/main/packages/ruby/examples/query.rb) is a short complete example. It uses SQLite in memory by default, so it needs no database server. Run these commands in `packages/ruby`. The second one needs the files that `cargo xtask dist` builds, and copies them into this package.

```bash
bundle install
```

```bash
bundle exec rake copy
```

```bash
bundle exec rake example
```

To use another database, set `DATABASE_URL` to an address such as `sqlite:data.db`, `postgres://user:password@127.0.0.1/database`, or `mysql://user:password@127.0.0.1/database`. The example creates the table `kaycue_example`, and removes it at the end.

## Run the tests

`bundle install` compiles the `mysql2` gem, which needs the MySQL or MariaDB client library. On Ubuntu, that is the `libmariadb-dev` package. The unit tests and the example do not need the database gems, so you can also skip them with `bundle config set --local without databases`.

```bash
bundle exec rake test       # unit tests, shared cases, the same with Active Support, and type signatures
```

```bash
KAYCUE_POSTGRES_URL=postgres://user:password@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:password@127.0.0.1/db bundle exec rake test:db
```

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue/blob/main/README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The gem also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates. The `wasmtime` gem has the Apache License 2.0 too.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
