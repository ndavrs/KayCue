# Dynamic Values Implementation Plan

**Goal:** JSON columns with paths, conversions, and Kusto's implicit conversions, identical on Postgres, MySQL, and
SQLite, in the core and every wrapper.

**Spec:** `docs/superpowers/specs/2026-12-26-dynamic-values-design.md`. Its four decisions come first.

Each stage is one pull request that leaves `main` releasable. Each one adds queries to `queries.kql`, expected
rows to `databases.rs`, and new column types to `check.js`, and writes the failing tests first.

## Rules for every stage

- A backend never rejects a plan. What one database cannot do is rejected in the binder.
- Every JSON type is tested in every position: string, integer, fraction, huge number, `true`, `false`, `null`,
  missing, object, array, and empty string.
- Paths are bound parameters, in the order of the text on MySQL and SQLite.
- `Expr::new` gets a factor for each repeated operand. Path guards and conversions repeat a lot.
- SQLite must work from version 3.35, so the SQL uses `json_extract` and `json_type`, and not `->`. Before 3.38, JSON
  support is a build option, which the documentation must say.
- Postgres must work from version 14, so the SQL cannot use `pg_input_is_valid`.

## Stage 0: Reference answers

- [ ] Get the owner's agreement to the emulator's license, then run it in Docker.
- [ ] Write `tools/kql-reference/`: a script that sends each expression with each JSON type to the emulator and
      writes `answers.json`. It covers the conversions, implicit comparisons, arithmetic, text operators,
      `isnull`, `isempty`, negative indexes, and duplicate keys.
- [ ] Commit `answers.json` with the emulator's version. Fill in the spec's table from it.
- [ ] Spike: print a real in the shortest form on all three databases, and compare 100,000 random values. Test the
      oldest supported versions too: Postgres 14, MySQL 8.0.17, and SQLite 3.35.

## Stage 1: The type

- [ ] `types.rs`, `schema.rs`: add `Dynamic`. Reject a unit on it.
- [ ] `binder.rs`: reject row filters, grouping, `distinct`, `sort`, `top`, `dcount`, and all operators on it, with the
      hint. Accept `isnull`, `isnotnull`, `isempty`, `isnotempty`, `coalesce`, and `iff`.
- [ ] `sql.rs`, `sqlite.rs`: scan with JSON `null` as SQL null, and return text.
- [ ] Protocol: the type `dynamic`, new shared cases, and `PROTOCOL.md`.
- [ ] Wrappers: the new type in each public API, its README row, and one test through each database driver, because
      drivers treat JSON columns differently.

## Stage 2: Paths

- [ ] `lexer.rs`, `parser.rs`: a postfix loop after a name, for `.name`, `['key']`, and `[integer]`. The lexer currently
      reads `['key']` as a quoted name, and has no token for `.`. Test `(j.a .. 5)`, `j.count`, `j.where`, `j.`, and `j[`.
- [ ] `ast.rs`, `plan.rs`: `ExprKind::Path { base, segments }`, with its exact meaning.
- [ ] `binder.rs`: check the base type and the limits, and add the automatic names from the spec.
- [ ] SQL: `->` with a type test on Postgres, `JSON_EXTRACT` with a type test on MySQL, and `json_extract` on SQLite.
      Database tests use keys with quotes, dots, backslashes, `$`, spaces, and non-ASCII letters.
- [ ] `assist.rs`: completion after `input.` must not suggest columns or functions, and hover works inside a path.
- [ ] No wrapper changes. Run all wrapper tests.

## Stage 3: Conversions

- [ ] `plan.rs`: one node for each target type, documented with the final table.
- [ ] SQL: guards before each cast, one function for each database.
- [ ] `catalog.rs`: documentation, and remove the functions from the unsupported list.
- [ ] A database test runs every row of `answers.json` on all three databases.
- [ ] Automatic names: `tostring(j.a)` is `j_a`.

## Stage 4: Implicit conversions

- [ ] `binder.rs`: insert the conversions that Kusto performs, for each operator that `answers.json` covers.
- [ ] Every other operator reports the error that names the function.
- [ ] Extend `check.js`, so that a second list of queries must be rejected by both KayCue and Kusto. Where KayCue
      is deliberately stricter, the list says so.
- [ ] Run `answers.json` for the operators too.

## Stage 5: Hints for known paths

- [ ] Schema, protocol option `paths`, and `assist.rs`. Test that a hidden column's paths never appear.
- [ ] Every wrapper: declare paths, reject misspelled options, and document them.

## Stage 6: Finish

- [ ] Documentation of all differences in `lib.rs` and the READMEs, including the result text and duplicate keys.
- [ ] Random comparison of paths and conversions on the three databases, then an independent review.

## Main risks

1. **Kusto's runtime rules** are unknown until stage 0. They can shrink stages 3 and 4.
2. **Size of the SQL.** Guards repeat operands, so chained conversions can reach the limit. The binder can put a
   conversion that is used twice into its own `Compute` step.
3. **Runtime failures.** `tostring()` of an object fails the query, and databases can evaluate a condition before
   the row filter. A hidden row can then make a query fail, as with integer overflow today.
