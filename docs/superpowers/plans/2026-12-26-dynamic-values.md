# Dynamic Values Implementation Plan

**Goal:** JSON columns with paths and conversions, identical on Postgres, MySQL, and SQLite, in the core and every
wrapper.

**Spec:** `docs/superpowers/specs/2026-12-26-dynamic-values-design.md`.

## First pull request

- [x] Read Microsoft's documentation, and record what it defines. The emulator is not used, because of its license.
- [x] The type `dynamic` in the core, the protocol, and every wrapper. A row filter on it is a configuration error.
- [x] Paths of any mix of keys and indexes, with fixed limits and Kusto's automatic column names.
- [x] `tostring`, `tolong`, `toreal`, `todouble`, and `tobool`.
- [x] `isnull`, `isnotnull`, `isempty`, `isnotempty`, `coalesce`, and `iff` on dynamic values.
- [x] An error that names the conversion for every operator that needs one.
- [x] A test of about 60 JSON values with every conversion on every database, and a JSON query through each driver.

## Second pull request

- [x] Search the documentation for operators on a dynamic value without a conversion.
- [x] Equality with text and Boolean literals, and text operators. All others keep the error that names the function.

## Later

- [ ] Known paths for autocomplete and hover. The schema, the protocol, and every wrapper declare them. A test must
      show that the paths of a hidden column never appear.
