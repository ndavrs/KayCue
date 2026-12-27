//! KayCue translates Kusto Query Language (KQL) into parameterized database queries.
//!
//! KayCue never connects to a database. The application describes its tables with a
//! [`Schema`], decides what the current user may read with an [`AccessPolicy`], and runs the
//! [`CompiledQuery`] that KayCue returns.
//!
//! ```
//! use kaycue::{AccessPolicy, Dialect, RowFilter, ScalarType, Schema, Table, Translator, Value};
//!
//! let schema = Schema::new([Table::new("Events")
//!     .source(["public", "events"])
//!     .column("tenant_id", ScalarType::Long)
//!     .column("level", ScalarType::String)])?;
//! let policy = AccessPolicy::new()
//!     .allow_rows("Events", RowFilter::equals("tenant_id", 42))
//!     .hide_column("Events", "tenant_id");
//!
//! let translator = Translator::new(&schema, &policy)?;
//! let query = translator.compile("Events | where level == 'error' | count", Dialect::Postgres).unwrap();
//! assert_eq!(query.params, [Value::Long(42), Value::String("error".into())]);
//! # Ok::<(), kaycue::ConfigError>(())
//! ```
//!
//! # What the application must do
//!
//! - Run [`Dialect::session_setup`] on each connection. Datetimes are in UTC.
//! - Set a query timeout, because a valid query can still be slow.
//! - Declare columns with a type that fits, as listed below.
//! - Treat the row filters as one layer of protection. A user who can write arbitrary
//!   expressions may learn something about hidden rows from query timing, or from errors such
//!   as an overflow. If users are hostile, also use the database's own row-level security.
//!
//! | Type | Postgres | MySQL | SQLite |
//! |---|---|---|---|
//! | `Bool` | `boolean` | `TINYINT(1)`, `BIT(1)` | `INTEGER` holding 0 or 1 |
//! | `Long` | `smallint`, `integer`, `bigint` | signed integer types | `INTEGER` |
//! | `Real` | any numeric type, converted to 64-bit floating point | the same | `REAL`, `NUMERIC` |
//! | `String` | `text`, `varchar`, `char`, with a deterministic collation | any text type | `TEXT` |
//! | `DateTime` | `timestamptz`, or `timestamp` and `date` holding UTC | `TIMESTAMP`, or `DATETIME` holding UTC | `TEXT` holding ISO 8601 |
//! | `Bool` with [`Storage::Text`] | any text type holding `true` or `false` | the same | `TEXT` holding `true` or `false` |
//! | `DateTime` with [`Storage::Integer`] | any signed integer type, counting from 1970-01-01 UTC | the same | the same |
//! | `Timespan`, always with [`Storage::Integer`] | any signed integer type | the same | the same |
//! | `Dynamic` | `jsonb`, `json` | `JSON` | `TEXT` holding JSON |
//!
//! SQLite does not enforce column types, so its columns must really hold the declared type. It
//! returns datetimes as text such as `2024-01-31T10:30:00.000000Z`. A stored datetime that is not
//! ISO 8601 makes the query fail with "integer overflow", because SQLite has no better way to
//! report an error.
//!
//! [`Storage::Integer`] never shows in a result. The query returns such a datetime like any other,
//! and every timespan as a whole number of microseconds. A stored integer that is not a datetime
//! from 0001-01-01 to 9999-12-31 makes a query that reads it fail.
//!
//! [`Storage::Text`] never shows in a result either. A stored text other than `true` and `false`, such as
//! `TRUE`, makes a query that reads it fail.
//!
//! [`Column::source`] gives a column another name in the database. Queries, results, messages about
//! queries, and the [`AccessPolicy`] use only the KQL name.
//!
//! [`Table::key`] names a column that identifies a row. The result then has its value for every row, even
//! if the query drops the column. [`CompiledQuery::key`] describes it.
//!
//! # JSON
//!
//! Users read the parts of a `dynamic` column with paths such as `input.a['b c'][0]`, and convert them
//! with `tostring()`, `tolong()`, `toreal()`, and `tobool()`. SQLite needs version 3.38 for this.
//! Comparing a part with text or a Boolean, such as `input.a == 'x'`, and text operators such as
//! `contains` need no conversion. [`Column::known_path`] declares paths that an editor can suggest.
//!
//! - A dynamic result is JSON text. Every database returns the same JSON value, but not the same text:
//!   `jsonb` and MySQL sort the keys, remove duplicates, add spaces, and can write a number in another
//!   form, such as `1.1` for `1.10`. MySQL and SQLite round numbers with more than about 17 digits.
//! - Objects must not contain a key twice. Postgres and MySQL use the last value, and SQLite the first.
//! - SQLite versions before 3.45 do not find a key that the JSON text writes with an escape, such as
//!   `\u00e9` for `é`.
//! - The conversions follow Microsoft's documentation. Where it does not define a result, the query
//!   fails, because any result could be wrong. Examples are `tolong()` of `1.5` or of the text `"+5"`, and
//!   `tostring()` of an object, an array, or a number with more than 15 digits. Kusto does not
//!   guarantee the order of keys either, so the text of an object cannot be matched. The error is an
//!   integer overflow on MySQL and SQLite, because they have no better way to report one.
//!
//! # Differences from Kusto
//!
//! - A null string stays null, although Kusto has no null strings. Text operators such as
//!   `contains` treat it as an empty string.
//! - Dividing by zero gives null.
//! - An integer that overflows 64 bits makes the database report an error.
//! - A `real` that overflows gives infinity on SQLite, like in Kusto, and an error on the others.
//! - `dcount()` is exact, and not an estimate.
//! - Datetimes and timespans have microsecond precision, and not 100 nanoseconds.
//! - Where possible, comparing a column that has [`Storage::Integer`] with a constant, or sorting by
//!   it, uses the stored integer directly, so that the database can use an index. Such a comparison
//!   does not notice a stored value that is outside the supported range or, on SQLite, not an
//!   integer. A computed timespan such as `1h + 5m`, and `==` or `!=` with a value that is not a whole
//!   number of units, still convert the column.
//! - In the same way, sorting by a column that has [`Storage::Text`], comparing it with `true` or
//!   `false`, and conditions such as `where failed and not(ok)` use the stored text directly. They do
//!   not notice any other text, which counts as neither true nor false. MySQL cannot use an index for
//!   this, or for other text, because the comparison is exact.
//!
//! # Platform independence
//!
//! The output depends only on the arguments. The crate has no dependencies or unsafe code, and
//! it does not use the clock, the locale, the file system, or the network. Limits are fixed
//! numbers and never depend on available memory or stack size.

mod assist;
mod ast;
mod binder;
mod catalog;
mod datetime;
mod diagnostic;
mod lexer;
mod parser;
mod plan;
mod schema;
mod sql;
mod types;

pub use assist::{CompletionItem, CompletionKind, Completions, Hover};
pub use diagnostic::{Diagnostic, DiagnosticCode, Span};
pub use schema::{AccessPolicy, Column, ConfigError, RowFilter, Schema, Table};
pub use sql::Dialect;
pub use types::{ScalarType, Storage, TimeUnit, Value};

/// The longest query text that KayCue accepts, in bytes.
pub const MAX_QUERY_BYTES: usize = 64 * 1024;

/// A column of the result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResultColumn {
    /// The column's name.
    pub name: String,
    /// The column's type. MySQL and SQLite return `Bool` columns as 0 or 1.
    pub ty: ScalarType,
}

/// A query that is ready for the application to run.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CompiledQuery {
    /// The query text. It contains no values from the user's query, only placeholders.
    pub sql: String,
    /// The values to bind, in placeholder order.
    pub params: Vec<Value>,
    /// The result columns, in order.
    pub columns: Vec<ResultColumn>,
    /// The column that identifies the table row behind each result row. The database returns it as one
    /// more column after `columns`. It is not a part of what the user asked for, so do not show it.
    ///
    /// Its name is never the name of another column, and can differ between queries. This is `None` if the
    /// table has no [`Table::key`], and after `summarize`, `distinct`, and `count`, because their rows stand
    /// for several table rows.
    pub key: Option<ResultColumn>,
}

/// Translates and analyzes the queries of one user.
///
/// It only borrows the schema and policy, so creating one per request is cheap.
#[derive(Debug, Clone, Copy)]
pub struct Translator<'a> {
    schema: &'a Schema,
    policy: &'a AccessPolicy,
    max_rows: Option<u32>,
}

impl<'a> Translator<'a> {
    /// Checks the policy against the schema. A rule that names an unknown table or column is
    /// an error, so that a typo cannot leave data exposed.
    pub fn new(schema: &'a Schema, policy: &'a AccessPolicy) -> Result<Self, ConfigError> {
        binder::check_policy(schema, policy)?;
        Ok(Translator { schema, policy, max_rows: None })
    }

    /// Limits how many rows any query can return.
    pub fn max_rows(mut self, rows: u32) -> Self {
        self.max_rows = Some(rows);
        self
    }

    /// Translates a query. If it has errors, returns all that were found.
    ///
    /// Whether a query is valid never depends on the dialect.
    pub fn compile(&self, query: &str, dialect: Dialect) -> Result<CompiledQuery, Vec<Diagnostic>> {
        let plan = self.plan(query)?;
        let (sql, params) = sql::generate(&plan, dialect);
        let column = |c: plan::OutputColumn| ResultColumn { name: c.name, ty: c.ty };
        let columns = plan.output.into_iter().map(column).collect();
        Ok(CompiledQuery { sql, params, columns, key: plan.key.map(column) })
    }

    /// Returns the errors in a query without translating it.
    pub fn check(&self, query: &str) -> Vec<Diagnostic> {
        self.plan(query).err().unwrap_or_default()
    }

    /// Suggests what can be typed at a byte offset, even if the query is incomplete.
    pub fn complete(&self, query: &str, offset: usize) -> Completions {
        if query.len() > MAX_QUERY_BYTES {
            return Completions { replace: Span::new(offset, offset), items: Vec::new() };
        }
        assist::complete(query, offset, self.schema, self.policy)
    }

    /// Describes the word at a byte offset.
    pub fn hover(&self, query: &str, offset: usize) -> Option<Hover> {
        if query.len() > MAX_QUERY_BYTES {
            return None;
        }
        assist::hover(query, offset, self.schema, self.policy)
    }

    fn plan(&self, query: &str) -> Result<plan::Plan, Vec<Diagnostic>> {
        let whole = Span::new(0, query.len());
        if query.len() > MAX_QUERY_BYTES {
            return Err(vec![Diagnostic::new(DiagnosticCode::LimitExceeded, whole, "This query is too long.")]);
        }
        let (ast, mut diagnostics) = parser::parse(query);
        let bound = binder::bind(&ast, self.schema, self.policy, self.max_rows.map(i64::from))
            // `new` already checked the policy, so this cannot happen.
            .map_err(|e| vec![Diagnostic::new(DiagnosticCode::InvalidValue, whole, e.to_string())])?;
        diagnostics.extend(bound.diagnostics);
        diagnostics.sort_by_key(|d| (d.span.start, d.span.end));
        match bound.plan {
            Some(plan) if diagnostics.is_empty() => Ok(plan),
            _ => Err(diagnostics),
        }
    }
}

/// Converts a byte offset into an offset in UTF-16 units, for Java and JavaScript.
pub fn utf16_offset(text: &str, byte_offset: usize) -> usize {
    text.char_indices().take_while(|(i, _)| *i < byte_offset).map(|(_, c)| c.len_utf16()).sum()
}

/// Converts an offset in UTF-16 units into a byte offset.
pub fn byte_offset(text: &str, utf16_offset: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= utf16_offset {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}
