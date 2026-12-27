# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Goal

KayCue lets any application, in any language, give its users a way to query its database in Kusto Query Language (KQL).

## Status

The core works for Postgres, MySQL, and SQLite. `packages/` contains wrappers for .NET, Go, Java, Node.js, PHP, Python, and Ruby. `.github/workflows/release.yml` publishes them, and `RELEASING.md` explains how. The `composer.json` in the root exists only because Packagist looks for it there.

## Commands

```bash
cargo test                                    # core and protocol tests, which need no database
cargo test -p kaycue --test api hover         # only the tests in api.rs whose name contains "hover"
UPDATE_GOLDEN=1 cargo test --test golden      # accept new SQL output, then review the diff of golden.txt
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo xtask dist                              # build kaycue.wasm and the license files into dist/
(cd tools/kql-conformance && npm ci && npm test)   # compare with Microsoft's KQL analyzer
```

The database tests run every query on Postgres, MySQL, and SQLite, and compare the rows. SQLite is built in. The two servers need an address, and the tests use only temporary tables there:

```bash
KAYCUE_POSTGRES_URL=postgres://user:pass@127.0.0.1/db KAYCUE_MYSQL_URL=mysql://user:pass@127.0.0.1/db cargo test -p kaycue-db-tests
```

The Node.js wrapper has its own commands, which run in `packages/node`. The database tests use the same two variables:

```bash
npm install && npm run build    # runs `cargo xtask dist` and copies the result; rerun after any Rust change
npm test                        # unit tests, shared cases, and type checks
npm run test:db
npm run example                 # web page with a KQL editor, on SQLite in memory
```

The other wrappers read the files that `cargo xtask dist` writes to `dist/`, so run it first. Each package's README lists its test commands, and `.github/workflows/ci.yml` runs all of them.

CI runs on pull requests and on `main`. macOS and ARM run only on `main`, so check them after a merge.

## Architecture

`crates/kaycue-core` contains the core, which Rust applications use directly as the crate `kaycue`. A query passes through these stages in its `src`: `lexer` → `parser` → `ast` → `binder` → `plan` → `sql`.

- `binder.rs` is the only stage that sees the schema and the access policy. It resolves names, checks types, and adds the mandatory row filter as the first step of the plan.
- `plan.rs` is the boundary between KQL and the databases. Each node's comment defines its exact meaning, including for nulls, and every backend must reproduce it. Backends cannot reject a plan. A feature that some database cannot run must be rejected in the parser or binder, so that validity never depends on the database.
- `sql.rs` writes one nested subquery per plan step. `value()` keeps exact null behavior, and `truth()` writes simpler SQL for places where null and false mean the same. `sql/sqlite.rs` holds what is special to SQLite: datetimes are integers inside the query, and integer overflow has to be detected with `checked()`. MySQL and SQLite parameters are positional, so parameters must be pushed in the order in which they appear in the text.
- A datetime or timespan can be stored as an integer (`Storage::Integer`). The scan reads the integer, and a `Compute` step after the row filter converts it. `Binder.stored` remembers the integer column until the first aggregation, so that comparisons with constants and sorts use it directly. Otherwise, the database could not use an index. A Boolean stored as text (`Storage::Text`) works in the same way.
- `sql/json.rs` writes JSON paths and conversions. The databases' own casts disagree about unusual values, so each conversion tests the value itself. Where Microsoft's documentation does not define a result, the query fails. Do not use the Kusto emulator to find the answer, because its license forbids it for this project.
- `Binder.key` is the table's key column. `Binder::aggregate` clears it, so every step that merges rows must go through that function. A step that combines tables, such as a later `join` or `union`, must clear it too.
- `Expr::new` in `plan.rs` counts how often a backend repeats each operand. If a backend starts to repeat an operand more often, update the factor there, because it prevents exponentially large SQL.
- `assist.rs` serves autocomplete and hover. It uses the scopes that the binder records for each operator, even when the query has errors.
- `catalog.rs` holds the names and documentation of operators and functions. To add a function, add it there and in `Binder::call`.

Every language uses the same core through one file, `kaycue.wasm`. `crates/kaycue-wasm` builds it, and `crates/kaycue-wasm/PROTOCOL.md` describes the JSON messages and what each wrapper must do. Read it before you change the messages or add a language. A mistake in a wrapper can silently remove a row filter, so both the wrappers and `kaycue-wasm` must reject every access rule that they do not fully understand.

`crates/kaycue-wasm/cases.json` holds test cases that every wrapper runs through its public API. To add one, write the `request`, run `UPDATE_GOLDEN=1 cargo test -p kaycue-wasm`, and review the `response`.

To change behavior, add a query to `tests/queries.kql`, which feeds the exact-output, database, and conformance tests, and add its expected rows to `crates/kaycue-db-tests/tests/databases.rs`.

KayCue is licensed under Apache 2.0. `cargo xtask dist` collects the licenses of the Rust libraries that are compiled into `kaycue.wasm`, and fails if one is not available under MIT. Before you add such a library, check that its license allows this. Tools that are used only for tests do not matter here.

## Confirmed requirements

1. KayCue is a library that applications written in any language can use.
2. KQL is the only query language it accepts.
3. It works with multiple databases, and the same query should work on each of them.
4. The application decides what data its users can query.
5. End users, who are mostly developers, write the queries.
6. It gives the frontend the data it needs for features such as autocomplete hints.
7. It does not need to include a query editor.
8. It must be possible to add MongoDB support later.
9. An unsupported KQL feature returns a clear error, never a wrong result. If any supported database cannot run a feature correctly, either natively or through emulation, KayCue rejects that feature on every database. For example, a feature that works on Postgres but not on MySQL is rejected on both.
10. KayCue generates the database query, and the application runs it. KayCue never connects to the database. The application supplies the schema and enforces query timeouts.
11. It reports errors with their position in the query, and provides hover information.
12. Values are always passed as bound parameters. Table and column names must match the schema and are always quoted. The schema can give a table or column a KQL name that differs from its database name. Messages about queries use only the KQL name.
13. The application can add mandatory filters that users cannot remove, such as `tenant_id = 42`. They apply every time a table is read, including inside joins and unions. A table without an access rule is rejected, and the application can hide columns.
14. The first version supports `where`, `project`, `extend`, `summarize`, `sort`, `top`, `take`, `count`, and `distinct`. `join` and `union` come later.
15. A new database must support everything KayCue already accepts before it is added, so that existing queries never break.
16. There is one core for every language. A language wrapper contains no KQL or SQL logic.
17. The core is written in Rust, on the condition that it behaves the same on every platform. Therefore, it must not use the clock, the locale, `HashMap` iteration order, Unicode tables from the standard library, or limits that depend on the platform. CI runs the same exact-output test on each platform.

## WebAssembly speed

Wrappers use WebAssembly, because one file works on every platform. The project owner had some doubt about it, because it is newer than the traditional C interface. A Java prototype was measured before the Java wrapper was built: after warm-up, a typical `compile` call takes about 0.5 ms with the build-time compiler of Chicory, and about 10 ms with its interpreter. The Java wrapper now uses Endive, the maintained successor of Chicory, which is equally fast. If WebAssembly ever becomes a problem, the same three functions can be compiled as a C library, without changing the core or the messages.

## What the requirements imply for the design

- MongoDB does not use SQL. Therefore, the representation between the KQL parser and the database backends must not assume SQL, and SQL generation belongs in the backends.
- Autocomplete has to work while the user is still typing. Therefore, the parser must handle incomplete queries and keep source positions, instead of stopping at the first error.
- Databases differ in behavior as well as syntax, so a direct translation can return different results. For example, KQL `==` is case-sensitive, but MySQL's default collations compare strings case-insensitively. KQL also sorts in descending order by default with nulls last, but Postgres puts nulls first in descending order.
- Autocomplete and error messages must respect the application's access rules, because suggesting a hidden table or column reveals that it exists.
