# Changelog

All packages have the same version.

## 0.3.0

### New

- **Booleans stored as text:** a `bool` column can hold the text `true` or `false`. Conditions on it can use an index.
- **Keys:** a table can name the column that identifies a row. Results then have its value for every row, even if the query drops the column, so that an application can open the record behind a row.

### Changes that can break existing code

- **All languages:** `find`, `print`, `search`, and `union` at the start of a query are now reserved for the KQL statements with these names, as in Kusto. A query for a table with such a name must write `['union']`. Autocomplete inserts this form.
- **Rust:** `Storage`, `TimeUnit`, `RowFilter`, `CompiledQuery`, and `ResultColumn` are now `#[non_exhaustive]`, so that later versions can add to them without breaking code. A `match` needs a `_` arm, a pattern for a struct needs `..`, and only KayCue can create the two structs. `CompiledQuery` has the new field `key`.
- **Java, .NET, and Ruby:** `CompiledQuery` has the new member `key`. Code that creates one in Java or Ruby must pass it, and code that deconstructs one in Java or .NET must include it. In .NET, `ColumnDefinition` also has the new member `Storage` at the end.
- **Go:** `Column`, `Table`, and `CompiledQuery` have new fields, so a literal needs field names.
- **Other wrappers of the core:** the response to `compile` has the new field `key`.

## 0.2.0

### New

- **JSON columns:** the type `dynamic` reads `jsonb` and `json` on Postgres, `JSON` on MySQL, and JSON text on SQLite 3.38 or later. Users read parts with paths such as `input.a['b c'][0]`, and convert them with `tostring()`, `tolong()`, `toreal()`, `todouble()`, and `tobool()`. Comparisons with text and Booleans need no conversion.
- **Known JSON paths:** an application can declare the usual paths of a JSON column, and autocomplete and hover show them.
- **Datetimes and timespans stored as integers:** a column can hold a number of seconds, milliseconds, or microseconds. Comparisons with constants can use an index.
- **Renamed columns:** a column can have a different name in KQL than in the database.
- `sum()` and `avg()` accept timespans.

### Fixed

- On Postgres, a timespan longer than about 285 years was rounded when a query added it to a datetime or used it in `bin()`.

### Changes that can break existing code

- **Rust:** `ScalarType` has the new value `Dynamic`, and is now `#[non_exhaustive]`. A `match` on it needs a `_` arm.
- **Go:** `Column` has new fields, so a literal needs field names: `kaycue.Column{Name: "a", Type: kaycue.Long}`.
- Very large Postgres queries that add timespans count as larger, so one that was just below the size limit can now be rejected.

## 0.1.0

The first version.
