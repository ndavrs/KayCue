//! What the application tells KayCue: which tables exist, and what the current user may read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::ast::PathStep;
use crate::parser::parse_path;
use crate::types::{ScalarType, Storage, Value};

/// A mistake in the schema or the access policy. This is the application's error, not the
/// user's, so applications should log it and not show it to users.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub(crate) String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// The longest column name that every database accepts. Postgres truncates longer ones.
const MAX_NAME_BYTES: usize = 63;

pub(crate) fn check_column_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        Err("A column name cannot be empty.")
    } else if name.len() > MAX_NAME_BYTES {
        Err("A column name cannot be longer than 63 bytes.")
    } else if name.starts_with(' ') || name.ends_with(' ') || name.chars().any(char::is_control) {
        Err("A column name cannot contain control characters, or start or end with a space.")
    } else {
        Ok(())
    }
}

/// A path inside a dynamic column that the application declared. Every index is 0, and stands for
/// all indexes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KnownPath {
    pub steps: Vec<PathStep>,
    pub ty: ScalarType,
}

/// A column of a [`Table`].
#[derive(Debug, Clone)]
pub struct Column {
    pub(crate) name: String,
    pub(crate) source: String,
    pub(crate) ty: ScalarType,
    pub(crate) storage: Storage,
    declared_paths: Vec<(String, ScalarType)>,
    /// The declared paths, after [`Schema::new`] has checked them.
    pub(crate) paths: Arc<[KnownPath]>,
}

impl Column {
    /// Creates a column whose name in the database is also `name`.
    pub fn new(name: impl Into<String>, ty: ScalarType) -> Self {
        let name = name.into();
        Column {
            source: name.clone(),
            name,
            ty,
            storage: Storage::Native,
            declared_paths: Vec::new(),
            paths: Arc::from([]),
        }
    }

    /// Sets the column's name in the database. Queries, results, and access rules use only the
    /// name given to [`Column::new`].
    pub fn source(mut self, name: impl Into<String>) -> Self {
        self.source = name.into();
        self
    }

    /// Declares how the database stores the values, such as a datetime as an integer number of
    /// milliseconds since 1970-01-01 UTC, or a Boolean as the text `true` or `false`.
    pub fn stored_as(mut self, storage: Storage) -> Self {
        self.storage = storage;
        self
    }

    /// Declares a path that the values of a [`ScalarType::Dynamic`] column usually have, and the
    /// type of its value. The path is written as in a query, but without the column name, such as
    /// `exit.code`, `['file name']`, or `items[0].id`. An index stands for every element.
    ///
    /// This only helps editors, which can then suggest the path and show its type. It does not
    /// change which queries are valid, or what they return.
    pub fn known_path(mut self, path: impl Into<String>, ty: ScalarType) -> Self {
        self.declared_paths.push((path.into(), ty));
        self
    }

    fn check_paths(&mut self) -> Result<(), String> {
        if !self.declared_paths.is_empty() && self.ty != ScalarType::Dynamic {
            return Err("Only a dynamic column can have known paths.".into());
        }
        let mut paths: Vec<KnownPath> = Vec::new();
        for (text, ty) in &self.declared_paths {
            let mut steps = parse_path(text).map_err(|e| format!("The path '{text}' is not valid. {e}"))?;
            for step in &mut steps {
                if let PathStep::Index(index) = step {
                    *index = 0;
                }
            }
            if paths.iter().any(|p| p.steps == steps) {
                return Err(format!("The path '{text}' is declared twice."));
            }
            paths.push(KnownPath { steps, ty: *ty });
        }
        self.paths = paths.into();
        Ok(())
    }
}

/// A table that queries can name.
#[derive(Debug, Clone)]
pub struct Table {
    pub(crate) name: String,
    pub(crate) source: Vec<String>,
    pub(crate) columns: Vec<Column>,
    pub(crate) key: Option<String>,
}

impl Table {
    /// Creates a table whose name in the database is also `name`.
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Table { source: vec![name.clone()], name, columns: Vec::new(), key: None }
    }

    /// Sets the table's name in the database, one part at a time: `["public", "events"]`.
    pub fn source<S: Into<String>>(mut self, parts: impl IntoIterator<Item = S>) -> Self {
        self.source = parts.into_iter().map(Into::into).collect();
        self
    }

    /// Adds a column. The name must match the database exactly.
    ///
    /// See the crate documentation for the database types that each [`ScalarType`] supports.
    pub fn column(self, name: impl Into<String>, ty: ScalarType) -> Self {
        self.add(Column::new(name, ty))
    }

    /// Adds a column that has a different name in the database, or is stored in another form.
    #[allow(clippy::should_implement_trait)]
    pub fn add(mut self, column: Column) -> Self {
        self.columns.push(column);
        self
    }

    /// Names the column that identifies a row, such as `id`. Then every result whose rows still are
    /// rows of the table has the value of this column, even if the query drops or replaces the column.
    /// See [`CompiledQuery::key`](crate::CompiledQuery::key).
    ///
    /// The application can read the key of every row that a user can read. Therefore, an
    /// [`AccessPolicy`] that hides this column is a configuration error.
    pub fn key(mut self, column: impl Into<String>) -> Self {
        self.key = Some(column.into());
        self
    }

    fn check(&self) -> Result<(), ConfigError> {
        let fail = |message: String| Err(ConfigError(format!("Table '{}': {message}", self.name)));
        if self.name.is_empty() {
            return fail("The name cannot be empty.".into());
        }
        if self.source.is_empty() || self.source.iter().any(|p| p.is_empty() || p.contains('\0')) {
            return fail("The source name is not valid.".into());
        }
        if self.columns.is_empty() {
            return fail("At least one column is required.".into());
        }
        let mut seen = BTreeSet::new();
        let mut sources = BTreeSet::new();
        for Column { name, source, ty, storage, .. } in &self.columns {
            if let Err(message) = check_column_name(name) {
                return fail(format!("Column '{name}': {message}"));
            }
            match (ty, storage) {
                (ScalarType::Timespan, Storage::Native) => {
                    return fail(format!(
                        "Column '{name}': A timespan column must be stored as an integer number of seconds, \
                         milliseconds, or microseconds."
                    ));
                }
                (_, Storage::Native)
                | (ScalarType::DateTime | ScalarType::Timespan, Storage::Integer(_))
                | (ScalarType::Bool, Storage::Text) => {}
                (_, Storage::Integer(_)) => {
                    return fail(format!(
                        "Column '{name}': Only datetime and timespan columns can be stored as a number of units."
                    ));
                }
                (_, Storage::Text) => {
                    return fail(format!(
                        "Column '{name}': Only bool columns can be stored as the text 'true' or 'false'."
                    ));
                }
            }
            if !seen.insert(name) {
                return fail(format!("Column '{name}' is declared twice."));
            }
            if source.is_empty() || source.contains('\0') {
                return fail(format!("Column '{name}': The source name is not valid."));
            }
            // Otherwise, hiding one of the columns would leave the same data visible in the other.
            if !sources.insert(source) {
                return fail(format!("Column '{name}': Another column already has the source '{source}'."));
            }
        }
        if let Some(key) = &self.key {
            match self.columns.iter().find(|c| c.name == *key) {
                None => return fail(format!("The key '{key}' is not a column.")),
                Some(column) if column.ty == ScalarType::Dynamic => {
                    return fail(format!("The key '{key}' cannot be a dynamic column."));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

/// All the tables in the application's database that KayCue may know about.
#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub(crate) tables: BTreeMap<String, Table>,
}

impl Schema {
    /// Checks the tables and builds a schema.
    pub fn new(tables: impl IntoIterator<Item = Table>) -> Result<Self, ConfigError> {
        let mut schema = Schema::default();
        for mut table in tables {
            table.check()?;
            for column in &mut table.columns {
                column
                    .check_paths()
                    .map_err(|e| ConfigError(format!("Table '{}': Column '{}': {e}", table.name, column.name)))?;
            }
            let name = table.name.clone();
            if schema.tables.insert(name.clone(), table).is_some() {
                return Err(ConfigError(format!("Table '{name}' is declared twice.")));
            }
        }
        Ok(schema)
    }
}

/// A condition that every row must meet before a user's query can see it. Later versions can add
/// conditions.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RowFilter {
    /// The column equals the value. String comparison is case-sensitive.
    Equals(String, Value),
    /// The column equals one of the values. An empty list matches no rows.
    In(String, Vec<Value>),
    /// Every filter matches. An empty list matches all rows.
    All(Vec<RowFilter>),
}

impl RowFilter {
    /// Requires `column` to equal `value`.
    pub fn equals(column: impl Into<String>, value: impl Into<Value>) -> Self {
        RowFilter::Equals(column.into(), value.into())
    }

    /// Requires `column` to equal one of `values`.
    pub fn is_in<V: Into<Value>>(column: impl Into<String>, values: impl IntoIterator<Item = V>) -> Self {
        RowFilter::In(column.into(), values.into_iter().map(Into::into).collect())
    }
}

/// What the current user may read. A table without a rule cannot be queried, and it
/// looks to the user as if it does not exist.
#[derive(Debug, Clone, Default)]
pub struct AccessPolicy {
    /// The allowed tables, each with the condition that its rows must meet.
    pub(crate) rules: BTreeMap<String, Option<RowFilter>>,
    pub(crate) hidden: BTreeMap<String, BTreeSet<String>>,
}

impl AccessPolicy {
    /// A policy that allows nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows every row of a table.
    pub fn allow_all_rows(mut self, table: impl Into<String>) -> Self {
        self.rules.entry(table.into()).or_default();
        self
    }

    /// Allows only the rows of a table that match the filter. If this is called more than
    /// once for a table, a row must match every filter.
    pub fn allow_rows(mut self, table: impl Into<String>, filter: RowFilter) -> Self {
        let rule = self.rules.entry(table.into()).or_default();
        *rule = Some(match rule.take() {
            Some(existing) => RowFilter::All(vec![existing, filter]),
            None => filter,
        });
        self
    }

    /// Hides a column. Queries cannot use it, and autocomplete and errors never mention it.
    /// Row filters can still use it.
    ///
    /// This does not allow the table by itself, so a table that has only hidden columns and
    /// no `allow` call is a configuration error.
    pub fn hide_column(mut self, table: impl Into<String>, column: impl Into<String>) -> Self {
        self.hidden.entry(table.into()).or_default().insert(column.into());
        self
    }
}
