//! The scalar types and values shared by every stage.

use std::fmt;

/// A KQL scalar type. Later versions can add types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScalarType {
    /// `true`, `false`, or null.
    Bool,
    /// A signed 64-bit integer.
    Long,
    /// A 64-bit floating-point number.
    Real,
    /// Unicode text.
    String,
    /// An instant in UTC, with microsecond precision.
    DateTime,
    /// A duration. Results carry it as a whole number of microseconds.
    Timespan,
    /// A JSON value: an object, an array, or a scalar. In results, it is JSON text.
    Dynamic,
}

impl ScalarType {
    /// The type's name in KQL.
    pub fn as_str(self) -> &'static str {
        match self {
            ScalarType::Bool => "bool",
            ScalarType::Long => "long",
            ScalarType::Real => "real",
            ScalarType::String => "string",
            ScalarType::DateTime => "datetime",
            ScalarType::Timespan => "timespan",
            ScalarType::Dynamic => "dynamic",
        }
    }

    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, ScalarType::Long | ScalarType::Real)
    }
}

impl fmt::Display for ScalarType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The unit of a datetime or timespan that the database stores as an integer. Later versions can add
/// units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeUnit {
    /// Whole seconds.
    Seconds,
    /// Whole milliseconds.
    Milliseconds,
    /// Whole microseconds.
    Microseconds,
}

impl TimeUnit {
    /// The unit's name in the wrapper protocol, such as `milliseconds`.
    pub fn as_str(self) -> &'static str {
        match self {
            TimeUnit::Seconds => "seconds",
            TimeUnit::Milliseconds => "milliseconds",
            TimeUnit::Microseconds => "microseconds",
        }
    }

    /// The number of microseconds in one unit.
    pub fn micros(self) -> i64 {
        match self {
            TimeUnit::Seconds => 1_000_000,
            TimeUnit::Milliseconds => 1_000,
            TimeUnit::Microseconds => 1,
        }
    }
}

/// How the database stores a column's values. Later versions can add forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Storage {
    /// The database type that the crate documentation lists for the column's type.
    #[default]
    Native,
    /// An integer count of the unit. For a datetime, the count starts at 1970-01-01 UTC.
    /// Only `datetime` and `timespan` columns can have it, and `timespan` columns require it.
    Integer(TimeUnit),
    /// The text `true` or `false`, in lower case. Only `bool` columns can have it.
    Text,
}

/// A value that the application binds to a query, or supplies in a row filter.
///
/// Dates are bound as [`Value::String`], and the generated SQL converts them, so
/// that every database driver can bind every value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A Boolean.
    Bool(bool),
    /// A signed 64-bit integer.
    Long(i64),
    /// A 64-bit floating-point number.
    Real(f64),
    /// Text.
    String(String),
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Long(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Real(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::String(v.to_owned())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::String(v)
    }
}
