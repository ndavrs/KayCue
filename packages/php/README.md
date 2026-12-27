# KayCue for PHP

This package lets your application's users query your Postgres, MySQL, or SQLite database in Kusto Query Language (KQL). It translates KQL into parameterized SQL, and your application runs that SQL with its own database driver.

It is a wrapper around the Rust core, which is compiled to WebAssembly. PHP cannot run WebAssembly itself, so the package uses [Wasmtime](https://wasmtime.dev), an open-source library, through PHP's FFI extension.

## Install

You need a 64-bit version of PHP 8.2 or later with the `ffi` extension. Add the package to your application, and then install the Wasmtime library:

```bash
composer require kaycue/kaycue
```

```bash
vendor/bin/kaycue-install
```

The last command downloads Wasmtime 48.0.12 from its GitHub releases over HTTPS, and checks the SHA-256 of the file. It supports Linux with glibc 2.28 or later, Linux with musl, macOS, and Windows, on x86-64 and ARM64. It needs the `curl` extension and the programs `tar` and `xz`. Only Linux with glibc on x86-64 is tested.

Composer deletes the library when it updates this package. To install it again automatically, add this to the `composer.json` of your application:

```json
"scripts": {
    "post-install-cmd": "kaycue-install",
    "post-update-cmd": "kaycue-install"
}
```

If the server has no internet access, `vendor/bin/kaycue-install --help` shows which file to download on another computer. If the library is already on the server, give its full path to KayCue: `new KayCue($tables, library: '/usr/local/lib/libwasmtime.so')`. Its major version must be 48. KayCue cannot check this, and another version can crash PHP.

Use a released version. The branches of the repository, such as `dev-main`, do not contain the built files.

### Build from the repository

The build needs [Rust](https://rustup.rs) and the `zip` extension.

1. Build the package in the `packages/php` directory:

   ```bash
   rustup target add wasm32-unknown-unknown
   cargo xtask dist
   composer package
   ```

2. Put `build/kaycue-0.2.0.zip` in a directory of its own, and add that directory to your application:

   ```bash
   composer config repositories.kaycue artifact /path/to/directory
   composer require kaycue/kaycue
   ```

## Use

```php
use KayCue\KayCue;

$kaycue = new KayCue(
    tables: [
        'Events' => [
            'source' => ['public', 'events'],
            'columns' => ['tenant_id' => 'long', 'id' => 'long', 'level' => 'string', 'created_at' => 'datetime'],
        ],
    ],
    cacheDir: '/var/cache/my-app/kaycue',
);

// Take the tenant from the login session.
$user = $kaycue->forUser(
    tables: ['Events' => ['where' => ['tenant_id' => $tenantId], 'hide' => ['tenant_id']]],
    maxRows: 1000,
);

$query = $user->compile("Events | where level == 'error' | take 10", 'postgres');
// $query->sql, $query->params, and $query->columns
```

If PHP keeps your application in memory between requests, create the `KayCue` object once.

### Set up a web server

Two settings matter for PHP-FPM and similar servers.

**Allow FFI.** By default, PHP allows FFI on the command line, but in web requests only for preloaded files. Preload KayCue in `php.ini`, and leave `ffi.enable` at its default, `preload`. Then no other code can use FFI in web requests.

```ini
opcache.enable=1
opcache.preload=/path/to/my-app/vendor/kaycue/kaycue/preload.php
opcache.preload_user=www-data
```

If you already have a preload script, `require` this file in it. Restart PHP-FPM after each update of the package. The other way is `ffi.enable=true`, but then any PHP code on the server can call C functions, so an attacker who can run PHP code can do more damage.

**Use a cache directory.** PHP starts from nothing for each web request. Without `cacheDir`, KayCue compiles the WebAssembly file each time, which takes about half a second. With it, the start takes a few milliseconds.

The cache contains machine code that PHP runs. Anyone who can write to the directory can run code in your application. Therefore, create a directory that only the PHP user can write to, and that is not inside the web root or a shared directory such as `/tmp`:

```bash
install -d -m 700 -o www-data -g www-data /var/cache/my-app/kaycue
```

KayCue creates files that only their owner can read. It throws a `ConfigException` if the directory or a file belongs to a user other than the PHP user or root, or if others can write to it. It does not check the parent directories. After an update, it creates a new file and leaves the old one, which you can delete. `cacheDir` does not work on Windows.

### Set up the connection

For Postgres and MySQL, run `$kaycue->sessionSetup($dialect)` on every new connection. It sets the time zone to UTC, and without it some date results are wrong. SQLite does not need this. The connection must use UTF-8.

Also set a query timeout, because a valid query can still be slow: `SET statement_timeout = 5000` for Postgres, or `SET max_execution_time = 5000` for MySQL. The SQLite extensions of PHP have no such setting.

### Run the query

Each driver has its own traps. [`examples/database.php`](https://github.com/ndavrs/KayCue/blob/main/packages/php/examples/database.php) contains a short function for each one, which you can copy.

| Driver | Function | What to know |
|---|---|---|
| PDO for SQLite | `runPdo` | |
| PDO for MySQL | `runPdo` | Set `PDO::ATTR_EMULATE_PREPARES` to `false`. |
| PDO for Postgres | `runPdoPostgres` | **Never pass the SQL to `PDO::prepare`.** |
| `pgsql` | `runPgsql` | |
| `mysqli` | `runMysqli` | |
| `sqlite3` | `runSqlite3` | |

- **PDO for Postgres** does not support the `$1` parameters that Postgres uses. It sends null for every value, without an error. The row filters then match no rows, and the `maxRows` limit disappears. `runPdoPostgres` replaces them with PDO's own `?` parameters outside quoted names, checks that every value has one, and lets PDO bind the values. It throws an error for a column name with a backslash at the end or before a double quote, because PDO can misread it. The `pgsql` extension needs no such step, because `pg_query_params` supports `$1`.
- **PDO** has no type for floats, and PHP rounds a float to 14 digits when it becomes a string. The functions write all 17 digits.
- **`$statement->execute($params)`** in PDO sends every value as a string. Use `bindValue` with a type.
- **PDO for MySQL** inserts the values into the SQL text by default. It then also replaces a `?` inside a column name.

### Decide what users can read

A user can query only the tables that you list in `forUser`. Every other table, and every column in `hide`, looks as if it does not exist.

Each table needs exactly one of these options:

- `where` lists conditions that every row must meet. Users cannot remove them. A list matches any of its values, and an empty list matches no rows.
- `'allRows' => true` allows every row.

The values must have the type of the column. For a `long` column, use an `int` and not a string such as `'42'`. A `real` column accepts a `float` or an `int`. Dates and enums are not supported.

A mistake such as an unknown column, a misspelled option, or a null value throws a `ConfigException`. KayCue never ignores the rule. Log this error, and do not show it to users.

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

```php
'columns' => [
    'created_at' => ['type' => 'datetime', 'unit' => 'milliseconds'],
    'duration' => ['type' => 'timespan', 'unit' => 'seconds'],
]
```

Users then write queries such as `where created_at > ago(1h) and duration > 30s`. The results do not show the unit: a `datetime` looks like any other, and a `timespan` is always a whole number of microseconds.

If the database stores a `bool` as the text `true` or `false`, declare that with `'storage' => 'text'`:

```php
'columns' => ['failed' => ['type' => 'bool', 'storage' => 'text']]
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

```php
'input' => [
    'type' => 'dynamic',
    'paths' => ['command' => 'string', 'exit.code' => 'long', 'items[0].id' => 'long'],
]
```

An index stands for every element of an array. Declared paths are only hints: other paths still work, and the results do not change.

### Rename columns

A column can have a different name in KQL than in the database. Give it a `source`, which is its name in the database:

```php
'columns' => [
    'level' => ['type' => 'string', 'source' => 'log_severity'],
    'duration' => ['type' => 'timespan', 'unit' => 'milliseconds', 'source' => 'duration_ms'],
]
```

Queries, results, error messages, and access rules use only the KQL name. Two columns of a table cannot have the same source, because hiding one of them would leave its data visible in the other.

### Identify the rows of a result

An application often opens a record when the user clicks a row, but the query can drop the column that identifies it. If you name that column as the `key` of the table, every row has its value:

```php
'Runs' => [
    'columns' => ['id' => 'long', 'name' => 'string'],
    'key' => 'id',
]
```

```php
$query = $user->compile('Runs | project name', 'sqlite');
// For each row, $row[$query->key->name] is the id. Do not show it, because it is not in $query->columns.
```

The database returns the key after the other columns. Its name is never the name of another column, so it can differ between queries. After `summarize`, `distinct`, and `count`, each row stands for several rows of the table, so `$query->key` is null. An access rule cannot hide the key.

### Read the results

`$query->columns` lists the name and KQL type of each result column. The drivers return some types in their own way:

- `pgsql` returns every value as a string, and `bool` values as `t` or `f`. PDO for Postgres returns `real` values as strings.
- MySQL and SQLite return `bool` values as 0 or 1.
- All drivers return datetimes as strings. They are in UTC, but only SQLite and Postgres write the offset: `2024-01-31T10:30:00.000000Z` and `2024-01-31 10:30:00+00`. MySQL returns `2024-01-31 10:30:00.000000`.

## Support an editor

KayCue does not include an editor, but it provides the data for one.

| Method | Returns |
|---|---|
| `$user->check($query)` | The errors, each with a `code`, a `message`, and a `span` to underline |
| `$user->complete($query, $offset)` | The suggestions at the cursor, and the text range that they replace |
| `$user->hover($query, $offset)` | A description of the word at the cursor, or `null` |

If a query has errors, `compile` throws a `KqlException` whose `diagnostics` property has the same content as `check`.

All positions are byte offsets, as in `substr`. **JavaScript counts differently**, so convert the positions for an editor in a browser, or they will be wrong after characters such as `é`:

```php
$offsets = new KayCue\Utf16Offsets($text);
$result = $user->complete($text, $offsets->toByte($cursorFromBrowser));
$start = $offsets->toUtf16($result->replace->start);
```

In a query that is not valid UTF-8, KayCue replaces each invalid byte with the control character U+001A, so that all positions stay the same.

## Run the example

[`query.php`](https://github.com/ndavrs/KayCue/blob/main/packages/php/examples/query.php) runs a few queries in the terminal. It uses SQLite in memory, so it needs no database server. Run these commands in `packages/php`, after `cargo xtask dist`:

```bash
composer install
composer build
bin/kaycue-install
composer example
```

To use another database, set `DATABASE_URL` to an address such as `sqlite:data.db`, `postgres://user:password@127.0.0.1/database`, or `mysql://user:password@127.0.0.1/database`. The example creates the table `kaycue_example`, and removes it at the end.

## Run the tests

```bash
composer test
```

The database tests also need a Postgres and a MySQL server:

```bash
KAYCUE_POSTGRES_URL=postgres://user:pass@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:pass@127.0.0.1/db composer test:db
```

## Supported KQL

See the [main README](https://github.com/ndavrs/KayCue/blob/main/README.md#supported-kql). KayCue reports an error for anything else.

## License

KayCue is available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0). The package also contains compiled code from a few other open-source projects. Their licenses are in `THIRD_PARTY_LICENSES.txt`, which the build creates. The Wasmtime library is not part of the package. `kaycue-install` downloads it, and it is available under the Apache License 2.0 with the LLVM exception.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
