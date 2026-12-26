# Changelog

All packages have the same version.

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
