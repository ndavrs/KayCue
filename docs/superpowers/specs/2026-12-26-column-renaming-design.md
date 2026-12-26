# Columns whose KQL name differs from the database name

Date: 2026-12-26 · Status: implemented, to be reviewed in the pull request

## Why

A table can already have a KQL name that differs from its name in the database, but a column cannot.
Applications need this too. For example, a column `duration_ms` that is read as a timespan should be
called `duration`, because its values are no longer milliseconds.

## Design

- A column has an optional `source`, which is its name in the database. The default is the KQL name.
- Everything in KayCue uses the KQL name: queries, results, access rules, errors, autocomplete, and hover.
  The source appears only in the SQL that reads the table.
- A message about a query never contains a source, because that would reveal a database name to users.
- The KQL name keeps its current rules. The source has the rules of a table's source: it cannot be empty or
  contain a NUL character.
- Two columns of a table cannot have the same source. Otherwise, hiding one of them would leave the
  same data visible through the other. Databases can also treat names that differ only in case as
  the same column. KayCue cannot know this, so the application must not declare both.
- Two columns can swap names, because the scan reads all sources before it assigns KQL names.

## API

- **Rust:** `Column::new(name, type).stored_as(storage).source(name)`, added with `Table::add`. It replaces
  `Table::stored_column`, which was never released.
- **Protocol:** the column options are `unit` and `source`, and at least one is required if the options
  are present.
- **Wrappers:** a `source` next to the `unit`, in the style of each language.

## Tests

- Golden SQL and a database test on all three databases with renamed, swapped, stored, hidden, and
  filtered columns.
- `cases.json` cases for a renamed column, an access rule that uses the source by mistake, and a duplicate source.
- A test in each wrapper, including for a source of the wrong type.
