# KayCue

KayCue lets an application give its users a way to query its database in Kusto Query Language (KQL). It translates KQL into parameterized Postgres, MySQL, or SQLite queries, enforces the application's access rules, and provides the data for autocomplete, hover, and error highlighting.

KayCue never connects to a database. The application runs the queries that it generates.

## Languages

| Language | Package |
|---|---|
| C# and other .NET languages | [`packages/dotnet`](packages/dotnet/README.md) |
| Go | [`packages/go`](packages/go/README.md) |
| Java and Kotlin | [`packages/java`](packages/java/README.md) |
| Node.js | [`packages/node`](packages/node/README.md) |
| PHP | [`packages/php`](packages/php/README.md) |
| Python | [`packages/python`](packages/python/README.md) |
| Ruby | [`packages/ruby`](packages/ruby/README.md) |
| Rust | [`crates/kaycue-core`](crates/kaycue-core/README.md) |

Each README explains how to install and use the package. To add a language, read the [wrapper protocol](crates/kaycue-wasm/PROTOCOL.md).

For a Rust example, the supported column types, and what the application must do, see the documentation at the top of `crates/kaycue-core/src/lib.rs`.

## Supported KQL

- Operators: `where`, `project`, `extend`, `summarize`, `sort`, `top`, `take`, `count`, and `distinct`.
- Aggregates: `count`, `countif`, `dcount`, `sum`, `avg`, `min`, and `max`.
- Functions: `ago`, `bin`, `coalesce`, `iff`, `isempty`, `isnotempty`, `isnotnull`, `isnull`, `not`, `now`, `strcat`, `strlen`, `tobool`, `todouble`, `tolong`, `toreal`, and `tostring`. The last five convert the parts of a JSON column, such as `tolong(input.exit.code)`.

Any other KQL feature produces an error that names the feature.

## License

KayCue is available under the [Apache License 2.0](LICENSE). The packages contain compiled code from a few other open-source projects, and the build writes their licenses to `THIRD_PARTY_LICENSES.txt`.

KayCue is an independent project. It is not affiliated with, endorsed by, or sponsored by Microsoft. It uses the names "Kusto Query Language" and "KQL" only to describe the query language that it accepts. Microsoft and Azure are trademarks of the Microsoft group of companies.
