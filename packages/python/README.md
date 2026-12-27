# KayCue for Python

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a wrapper around the Rust core, which is compiled to WebAssembly. The package runs it with [`wasmtime`](https://pypi.org/project/wasmtime/), its only dependency, which `pip` installs. `wasmtime` has ready-made packages for Linux, macOS, and Windows, on x86-64 and ARM.

## Install

You need Python 3.10 or later.

```bash
python -m pip install kaycue
```

### Build from the repository

The build needs [Rust](https://rustup.rs).

1. Add the WebAssembly target to Rust:

   ```bash
   rustup target add wasm32-unknown-unknown
   ```

2. Build the package from the `packages/python` directory:

   ```bash
   cargo xtask dist
   python scripts/copy_dist.py
   python -m pip install build
   python -m build
   ```

3. Install the resulting file in your application's environment:

   ```bash
   python -m pip install /path/to/KayCue/packages/python/dist/kaycue-0.2.0-py3-none-any.whl
   ```

People who install that file, or the `.tar.gz` file next to it, do not need Rust.

## Use

```python
from kaycue import KayCue, KqlError

# Create this once, when the application starts.
kaycue = KayCue(
    tables={
        "Events": {
            "source": ["public", "events"],
            "columns": {"tenant_id": "long", "id": "long", "level": "string", "created_at": "datetime"},
        },
    },
)

# Create this for each request, from the login session.
user = kaycue.for_user(
    tables={"Events": {"where": {"tenant_id": session.tenant_id}, "hide": ["tenant_id"]}},
    max_rows=1000,
)

query = user.compile("Events | where level == 'error' | take 10", "postgres")
with psycopg.RawCursor(connection) as cursor:
    rows = cursor.execute(query.sql, query.params).fetchall()
```

The first `KayCue` object in a process takes longer to create, because it compiles the WebAssembly file. Therefore, create it when the application starts, and not during a request. Several threads can share all of these objects. The calls of one `KayCue` object run one at a time.

The package has type hints, so a type checker such as mypy finds many mistakes in the schema and the access rules.

### Set up the connection

For Postgres and MySQL, run `kaycue.session_setup(dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this. Also set a query timeout, because a valid query can still be slow.

[`examples/database.py`](https://github.com/ndavrs/KayCue/blob/main/packages/python/examples/database.py) shows the complete setup for each driver below. Always pass `query.params` to the driver, and never put the values into the SQL text yourself.

| Driver | How to run a query |
|---|---|
| `sqlite3` | `connection.execute(query.sql, query.params)` |
| `psycopg` (version 3) | `psycopg.RawCursor(connection).execute(query.sql, query.params)`, or `AsyncRawCursor`. The normal cursor does not support the `$1` placeholders in the SQL. |
| `mysql-connector-python` | `connection.cursor(prepared=True).execute(query.sql, query.params)`, on a connection with `use_pure=True` |
| `PyMySQL` | `PREPARE` and `EXECUTE` statements, as `open_pymysql` in the example shows |

Two of these need special care:

- **`mysql-connector-python`:** Without `use_pure=True`, the driver sends a `float` with only 32 bits. A comparison with a value such as `0.1` then silently returns the wrong rows.
- **`PyMySQL`:** Do not replace `?` with `%s` in the SQL. The SQL can contain `%` as an operator, and `?` or `%` in a column name. The example stores the values in MySQL variables instead, and the server binds them.

Other drivers are not tested.

### Decide what users can read

A user can query only the tables that you list in `for_user`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs exactly one of these options:

- `"where"` lists conditions that every row must meet. Users cannot remove them. A list or tuple matches any of its values, and an empty one matches no rows.
- `"all_rows": True` allows every row.

The values in `where` can be `bool`, `int`, `float`, or `str`. The type must fit the column. A `real` column also accepts an `int`.

A mistake such as an unknown column, a misspelled option, or a `None` value raises a `KayCueConfigError`. KayCue never ignores the rule. Log this error, and do not show it to users. A misspelled argument of `for_user` itself raises a `TypeError`, as usual in Python.

`max_rows` is the most rows that a query can return. If you leave it out or pass `None`, there is no limit.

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

```python
"columns": {
    "created_at": {"type": "datetime", "unit": "milliseconds"},
    "duration": {"type": "timespan", "unit": "seconds"},
}
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `datetime` looks like any other, and a `timespan` is always a whole number of microseconds.

If the database stores a `bool` as the text `true` or `false`, declare that with `"storage": "text"`:

```python
"columns": {"failed": {"type": "bool", "storage": "text"}}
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

```python
"input": {
    "type": "dynamic",
    "paths": {"command": "string", "exit.code": "long", "items[0].id": "long"},
}
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `source`, which is its name in the database:

```python
"columns": {
    "level": {"type": "string", "source": "log_severity"},
    "duration": {"type": "timespan", "unit": "milliseconds", "source": "duration_ms"},
}
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the `key` of the table, every row has its value:

```python
"Runs": {
    "columns": {"id": "long", "name": "string"},
    "key": "id",
}
```

```python
query = user.compile("Runs | project name", "sqlite")
# For each row, the value of the column query.key.name is the id. Do not show it, because it is not in query.columns.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `query.key` is `None`. An access rule cannot hide the key.

### Read the results

`compile` also returns `columns`, which lists the name and KQL type of each result column. The drivers return some types in their own way:

| Type | `psycopg` | MySQL drivers | `sqlite3` |
|---|---|---|---|
| `bool` | `bool` | `int`, 0 or 1 | `int`, 0 or 1 |
| `datetime` | `datetime` in UTC | `datetime` in UTC, but without `tzinfo` | text such as `2024-01-31T10:30:00.000000Z` |
| `string` | `str` | `str` from `PyMySQL`, and UTF-8 `bytes` from `mysql-connector-python` | `str` |

A `timespan`, such as the difference between two datetimes, is a whole number of microseconds.

## Support an editor

KayCue does not include an editor, but it provides the data for one.

| Method | Returns |
|---|---|
| `user.check(query)` | The errors, each with a `code`, a `message`, and a `span` to underline |
| `user.complete(query, offset)` | The suggestions at the cursor, and the text range that they replace |
| `user.hover(query, offset)` | A description of the word at the cursor, or `None` |

If a query has errors, `compile` raises a `KqlError` whose `diagnostics` attribute has the same content as `check`. All results are dataclasses, so `dataclasses.asdict` prepares them for JSON:

```python
try:
    compiled = user.compile(query, "postgres")
except KqlError as error:
    return {"diagnostics": [asdict(d) for d in error.diagnostics]}, 400
```

All positions are Python string indexes. JavaScript counts differently: a character such as 😀 has length 1 in Python, but length 2 in JavaScript. Therefore, convert the positions that you exchange with a web page:

```python
from kaycue import from_utf16, to_utf16

completions = user.complete(query, from_utf16(query, cursor))
start = to_utf16(query, completions.replace.start)
end = to_utf16(query, completions.replace.end)
```

## Run the example and the tests

Run these commands in `packages/python`, after `cargo xtask dist`. The groups of development packages need pip 25.1 or later.

```bash
python scripts/copy_dist.py
python -m pip install -e . --group dev --group db
python examples/query.py
```

The example uses SQLite in memory. To use another database, set `DATABASE_URL` to an address such as `sqlite:data.db`, `postgres://user:password@127.0.0.1/database`, or `mysql://user:password@127.0.0.1/database`. The example creates the table `kaycue_python_example`, and removes it at the end.

```bash
python -m pytest             # unit tests and shared cases
python -m mypy               # type checks
python -m pytest tests/db    # driver tests
```

The driver tests need the addresses of two servers in `KAYCUE_POSTGRES_URL` and `KAYCUE_MYSQL_URL`. They create the table `kaycue_python_test`, and remove it at the end.

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
