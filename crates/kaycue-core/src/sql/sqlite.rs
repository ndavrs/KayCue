//! The parts of SQL generation that are special to SQLite.
//!
//! SQLite has no datetime type, so datetimes are integers inside the query: microseconds since
//! 1970-01-01 UTC. They are read from ISO 8601 text and written as ISO 8601 text.
//!
//! SQLite also does not report integer overflow. It silently continues with an approximate
//! `real`. Further arithmetic keeps that type, so a `real` where an integer belongs is proof of
//! an overflow. Arithmetic therefore stays unchecked, and [`Writer::checked`] tests the type
//! once, where the value is used for something else.

use super::{datetime_range, Dialect, Part, Writer};
use crate::plan::*;
use crate::types::{ScalarType, Value};

/// Makes the query fail with "integer overflow". SQLite has no direct way to raise an error.
pub(super) const FAIL: &str = "abs(-9223372036854775807 - 1)";

/// Writes the steps as a chain of common table expressions, each reading the one before.
pub(super) fn chain(scan: String, parts: Vec<Part>, uses_clock: bool) -> (String, Vec<Value>) {
    let mut sql = String::from("WITH ");
    if uses_clock {
        // 'now' can change while a query runs, so it is read once.
        sql.push_str(
            "kaycue_clock AS MATERIALIZED (SELECT CAST(strftime('%s', 'now') AS INTEGER) * 1000000 \
             + CAST(substr(strftime('%f', 'now'), 4) AS INTEGER) * 1000 AS now), ",
        );
    }
    sql.push_str(&format!("kaycue_q0 AS ({scan})"));
    let mut params = Vec::new();
    let last = parts.len() - 1;
    for (index, part) in parts.into_iter().enumerate() {
        let step = format!("{} FROM kaycue_q{index} AS q{index}{}", part.select, part.rest);
        if index == last {
            sql.push_str(&format!(" {step}"));
        } else {
            sql.push_str(&format!(", kaycue_q{} AS ({step})", index + 1));
        }
        params.extend(part.select_params);
        params.extend(part.rest_params);
    }
    (sql, params)
}

/// Combines items as a balanced tree, because SQLite limits the depth of an expression.
pub(super) fn balance(mut items: Vec<String>, combine: &dyn Fn(String, String) -> String) -> String {
    while items.len() > 1 {
        let mut next = Vec::with_capacity(items.len().div_ceil(2));
        let mut iter = items.into_iter();
        while let Some(left) = iter.next() {
            next.push(match iter.next() {
                Some(right) => combine(left, right),
                None => left,
            });
        }
        items = next;
    }
    items.pop().unwrap_or_default()
}

pub(super) fn scan_column(name: &str, ty: ScalarType) -> String {
    match ty {
        ScalarType::Bool => format!("({name} <> 0)"),
        ScalarType::Real => format!("CAST({name} AS REAL)"),
        // The column may have been declared to ignore case.
        ScalarType::String => format!("{name} COLLATE BINARY"),
        ScalarType::DateTime => parse_micros(name),
        // This also makes the query fail if the text is not JSON.
        ScalarType::Dynamic => format!("NULLIF(json({name}), 'null')"),
        _ => name.to_owned(),
    }
}

/// Converts ISO 8601 text to microseconds. Anything else makes the query fail, because SQLite
/// would otherwise treat it as null or as a completely different date.
fn parse_micros(name: &str) -> String {
    // SQLite keeps only milliseconds, so the fraction is cut out and converted separately. The
    // added dot makes sure that there is one. A time zone can follow the fraction.
    let text = format!("({name} || '.')");
    let dot = format!("instr({text}, '.')");
    let zone = format!("rtrim(ltrim(substr({text}, {dot} + 1), '0123456789'), '.')");
    let seconds = format!("CAST(strftime('%s', substr({text}, 1, {dot} - 1) || {zone}) AS INTEGER)");
    let fraction = format!("CAST(round(CAST('0' || substr({text}, {dot}) AS REAL) * 1000000) AS INTEGER)");
    format!(
        "CASE WHEN {name} IS NULL THEN NULL \
         WHEN {name} GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*' \
         THEN COALESCE({seconds}, {FAIL}) * 1000000 + {fraction} ELSE {FAIL} END"
    )
}

/// Converts microseconds to text such as `2024-01-31T10:30:00.000000Z`.
pub(super) fn format_micros(value: &str) -> String {
    let fraction = format!("((({value} % 1000000) + 1000000) % 1000000)");
    format!(
        "strftime('%Y-%m-%dT%H:%M:%S', ({value} - {fraction}) / 1000000, 'unixepoch') || printf('.%06dZ', {fraction})"
    )
}

fn check(value: &str) -> String {
    format!("CASE typeof({value}) WHEN 'real' THEN {FAIL} ELSE {value} END")
}

impl Writer {
    pub(super) fn note_overflow(&mut self, id: ColumnId, e: &Expr) {
        // An integer sum can produce an overflowed value only from another one, and otherwise
        // reports its own error.
        if self.dialect == Dialect::Sqlite && e.may_overflow {
            self.unchecked.insert(id);
        }
    }

    /// Writes an expression for a place that must not see an overflowed integer.
    pub(super) fn checked(&mut self, e: &Expr) -> String {
        if self.dialect != Dialect::Sqlite || !e.may_overflow {
            return self.value(e);
        }
        // Written twice, because each copy needs its own parameters.
        let (first, second) = (self.value(e), self.value(e));
        format!("(CASE typeof({first}) WHEN 'real' THEN {FAIL} ELSE {second} END)")
    }

    pub(super) fn checked_column(&self, id: ColumnId) -> String {
        let name = format!("c{id}");
        if self.unchecked.contains(&id) {
            format!("({})", check(&name))
        } else {
            name
        }
    }

    /// Writes the expressions that differ from the other databases.
    pub(super) fn sqlite_value(&mut self, e: &Expr) -> Option<String> {
        Some(match &e.kind {
            ExprKind::Literal(literal) => {
                let (value, ty) = match literal {
                    // Many SQLite drivers cannot bind a Boolean.
                    Literal::Bool(v) => (Value::Long(i64::from(*v)), "INTEGER"),
                    Literal::Long(v) | Literal::Timespan(v) | Literal::DateTime(v) => (Value::Long(*v), "INTEGER"),
                    Literal::Real(v) => (Value::Real(*v), "REAL"),
                    Literal::String(v) => (Value::String(v.clone()), "TEXT"),
                };
                format!("CAST({} AS {ty})", self.param(value))
            }
            ExprKind::Now => {
                self.uses_clock = true;
                "(SELECT now FROM kaycue_clock)".into()
            }
            ExprKind::Text { op: TextOp::Contains, left, right } => {
                format!("(instr({}, {}) > 0)", self.text(left), self.text(right))
            }
            ExprKind::Text { op: TextOp::StartsWith, left, right } => {
                let (text, part, same) = (self.text(left), self.text(right), self.text(right));
                format!("(substr({text}, 1, length({part})) = {same})")
            }
            ExprKind::Text { op: TextOp::EndsWith, left, right } => {
                let (text, again) = (self.text(left), self.text(left));
                let (part, same) = (self.text(right), self.text(right));
                format!("(substr({text}, max(length({again}) - length({part}), 0) + 1) = {same})")
            }
            // SQLite's lower() converts only ASCII letters.
            ExprKind::FoldCase { text, .. } => format!("lower({})", self.value(text)),
            ExprKind::ToReal(inner) => format!("CAST({} AS REAL)", self.checked(inner)),
            ExprKind::FromUnits { value, unit } => {
                // A column can hold a value of any type, whatever type it was declared with.
                let (null, test, then) = (self.value(value), self.value(value), self.value(value));
                let range = if e.ty == ScalarType::DateTime {
                    let (low, high) = datetime_range(*unit);
                    format!(" AND {} BETWEEN {low} AND {high}", self.value(value))
                } else {
                    String::new()
                };
                let integer = format!(
                    "(CASE WHEN {null} IS NULL THEN NULL WHEN typeof({test}) = 'integer'{range} THEN {then} ELSE {FAIL} END)"
                );
                match unit.micros() {
                    1 => integer,
                    micros => format!("({integer} * {micros})"),
                }
            }
            ExprKind::Arith { op: ArithOp::Mod, left, right } => {
                let (l, r) = (self.checked(left), self.checked(right));
                let (l2, r2, r3) = (self.checked(left), self.checked(right), self.checked(right));
                // SQLite gives null for a zero divisor.
                format!("(({l} % {r}) + CASE WHEN ({l2} % {r2}) < 0 THEN abs({r3}) ELSE 0 END)")
            }
            ExprKind::AddTime { time: left, span: right } => format!("({} + {})", self.value(left), self.value(right)),
            ExprKind::TimeBetween { left, right } => format!("({} - {})", self.value(left), self.value(right)),
            ExprKind::Bin { value, size } if value.ty != ScalarType::Real => {
                // `%` loses the sign of an overflow, but the first operand keeps it.
                // Datetime bins count from 0001-01-01.
                let origin = if value.ty == ScalarType::DateTime { " + 62135596800000000" } else { "" };
                let (first, l, s) = (self.value(value), self.value(value), self.value(size));
                let (l2, s2, s3) = (self.value(value), self.value(size), self.value(size));
                format!(
                    "({first} - ((({l}{origin}) % {s}) + CASE WHEN (({l2}{origin}) % {s2}) < 0 THEN {s3} ELSE 0 END))"
                )
            }
            ExprKind::Bin { value, size } => {
                // Some builds have no floor(), so whole numbers are cut off and corrected.
                // Beyond 2^52, every real is already whole.
                let mut quotient = || format!("({} / {})", self.value(value), self.value(size));
                let (a, b, c, d, e) = (quotient(), quotient(), quotient(), quotient(), quotient());
                let size = self.value(size);
                format!(
                    "(CASE WHEN abs({a}) < 4503599627370496.0 \
                     THEN CAST({b} AS INTEGER) - ({c} < CAST({d} AS INTEGER)) ELSE {e} END * {size})"
                )
            }
            ExprKind::TextLength(inner) => format!("length({})", self.text(inner)),
            ExprKind::Concat(items) => {
                let items = items.iter().map(|i| self.text(i)).collect();
                balance(items, &|l, r| format!("({l} || {r})"))
            }
            _ => return None,
        })
    }
}
