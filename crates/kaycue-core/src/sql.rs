//! The SQL backends. All databases share one writer, because they differ only in how some
//! expressions are written. `sqlite.rs` holds the larger differences of SQLite.
//!
//! Each plan step becomes one subquery. This keeps the meaning of every step separate, and the
//! databases merge the subqueries when they optimize. Postgres and MySQL get nested subqueries.
//! SQLite gets a chain of common table expressions, because its parser limits nesting. Inner columns are named `c0`,
//! `c1`, and so on, and user-visible names appear only in the outermost SELECT.

mod json;
mod sqlite;

use std::collections::BTreeSet;

use crate::datetime::{format_datetime, MAX_DATETIME, MICROS_PER_SECOND, MIN_DATETIME};
use crate::plan::*;
use crate::types::{ScalarType, TimeUnit, Value};
pub(crate) use json::CONVERT_COPIES;

/// A database that KayCue can generate queries for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dialect {
    /// Postgres 14 or later. Parameters are written `$1`, `$2`, and so on.
    Postgres,
    /// MySQL 8.0.17 or later. Parameters are written `?`.
    MySql,
    /// SQLite 3.35 or later. Parameters are written `?`.
    Sqlite,
}

impl Dialect {
    /// The statement that the application must run once on each connection.
    ///
    /// Without it, Postgres and MySQL convert some datetimes to the local time zone, and
    /// queries can return wrong results. SQLite needs no setup, so its statement does nothing.
    pub fn session_setup(self) -> &'static str {
        match self {
            Dialect::Postgres => "SET TIME ZONE 'UTC'",
            Dialect::MySql => "SET time_zone = '+00:00'",
            Dialect::Sqlite => "SELECT 1",
        }
    }
}

/// One column that the row order depends on, carried under a hidden name.
struct OrderColumn {
    name: String,
    ty: ScalarType,
    descending: bool,
    nulls_first: bool,
}

/// Marks a parameter until the final order is known. Names cannot contain this character.
const PLACEHOLDER: &str = "\0";

struct Writer {
    dialect: Dialect,
    params: Vec<Value>,
    /// Integer columns that may hold an overflowed value. Only SQLite needs this.
    unchecked: BTreeSet<ColumnId>,
    uses_clock: bool,
}

/// The text of one step, before and after the subquery that it reads.
struct Part {
    select: String,
    select_params: Vec<Value>,
    rest: String,
    rest_params: Vec<Value>,
}

pub(crate) fn generate(plan: &Plan, dialect: Dialect) -> (String, Vec<Value>) {
    let mut w = Writer { dialect, params: Vec::new(), unchecked: BTreeSet::new(), uses_clock: false };
    let scan = w.scan(plan);
    let mut order = Vec::new();
    let mut parts: Vec<Part> =
        plan.steps.iter().enumerate().map(|(index, step)| w.step(index, step, &mut order)).collect();
    parts.push(w.output(plan, &order));
    let (sql, params) =
        if dialect == Dialect::Sqlite { sqlite::chain(scan, parts, w.uses_clock) } else { nest(scan, parts) };
    (number_placeholders(&sql, dialect), params)
}

/// Puts each step inside the next one. Parameters are positional in MySQL, so they follow the
/// order of the text: a step's SELECT list comes before the subquery that it reads.
fn nest(scan: String, parts: Vec<Part>) -> (String, Vec<Value>) {
    let mut sql = scan;
    let mut params = Vec::new();
    for (index, part) in parts.into_iter().enumerate() {
        sql = format!("{} FROM ({sql}) AS q{index}{}", part.select, part.rest);
        params = [part.select_params, params, part.rest_params].concat();
    }
    (sql, params)
}

fn number_placeholders(sql: &str, dialect: Dialect) -> String {
    let mut parts = sql.split(PLACEHOLDER);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for (index, part) in parts.enumerate() {
        match dialect {
            Dialect::Postgres => out.push_str(&format!("${}", index + 1)),
            Dialect::MySql | Dialect::Sqlite => out.push('?'),
        }
        out.push_str(part);
    }
    out
}

impl Writer {
    fn is_postgres(&self) -> bool {
        self.dialect == Dialect::Postgres
    }

    fn step(&mut self, index: usize, step: &Step, order: &mut Vec<OrderColumn>) -> Part {
        let mut rest_params = Vec::new();
        let (select, rest) = match step {
            Step::Filter(predicate) => {
                let rest = format!(" WHERE {}", self.truth(predicate));
                rest_params = std::mem::take(&mut self.params);
                ("SELECT *".into(), rest)
            }
            Step::Compute(columns) => {
                let list: Vec<_> = columns.iter().map(|(id, e)| format!("{} AS c{id}", self.value(e))).collect();
                for (id, e) in columns {
                    self.note_overflow(*id, e);
                }
                (format!("SELECT q{index}.*, {}", list.join(", ")), String::new())
            }
            Step::Sort(keys) => {
                let name = |k| format!("s{index}_{k}");
                let list: Vec<_> = keys
                    .iter()
                    .enumerate()
                    .map(|(k, key)| format!("{} AS {}", self.checked(&key.expr), name(k)))
                    .collect();
                *order = keys
                    .iter()
                    .enumerate()
                    .map(|(k, key)| OrderColumn {
                        name: name(k),
                        ty: key.expr.ty,
                        descending: key.descending,
                        nulls_first: key.nulls_first,
                    })
                    .collect();
                (format!("SELECT q{index}.*, {}", list.join(", ")), String::new())
            }
            Step::Limit(rows) => {
                let limit = self.limit(*rows);
                rest_params = std::mem::take(&mut self.params);
                ("SELECT *".into(), format!("{} LIMIT {limit}", self.order_by(order)))
            }
            Step::Aggregate { keys, aggregates } => {
                order.clear();
                let keys: Vec<_> = keys.iter().map(|id| (id, self.checked_column(*id))).collect();
                let mut list: Vec<_> = keys
                    .iter()
                    .map(|(id, key)| if key.starts_with('c') { key.clone() } else { format!("{key} AS c{id}") })
                    .collect();
                for (id, aggregate) in aggregates {
                    list.push(format!("{} AS c{id}", self.aggregate(aggregate)));
                }
                self.unchecked.clear();
                for (id, aggregate) in aggregates {
                    if let Aggregate::Sum(e) | Aggregate::AvgTimespan(e) = aggregate {
                        self.note_overflow(*id, e);
                    }
                }
                let keys: Vec<_> = keys.into_iter().map(|(_, key)| key).collect();
                let group = if keys.is_empty() { String::new() } else { format!(" GROUP BY {}", keys.join(", ")) };
                (format!("SELECT {}", list.join(", ")), group)
            }
        };
        Part { select, select_params: std::mem::take(&mut self.params), rest, rest_params }
    }

    /// The outermost SELECT, which gives the columns their visible names.
    fn output(&mut self, plan: &Plan, order: &[OrderColumn]) -> Part {
        let list: Vec<_> = plan
            .output
            .iter()
            .chain(&plan.key)
            .map(|c| {
                let mut value = self.checked_column(c.id);
                if self.dialect == Dialect::Sqlite && c.ty == ScalarType::DateTime {
                    value = sqlite::format_micros(&value);
                }
                // Some drivers would otherwise parse the JSON, and return a value of their own type.
                if c.ty == ScalarType::Dynamic {
                    value = match self.dialect {
                        Dialect::Postgres => format!("CAST({value} AS text)"),
                        Dialect::MySql => format!("CAST({value} AS CHAR)"),
                        Dialect::Sqlite => value,
                    };
                }
                format!("{value} AS {}", self.quote(&c.name))
            })
            .collect();
        Part {
            select: format!("SELECT {}", list.join(", ")),
            select_params: Vec::new(),
            rest: self.order_by(order),
            rest_params: Vec::new(),
        }
    }

    fn quote(&self, name: &str) -> String {
        match self.dialect {
            Dialect::Postgres | Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
            Dialect::MySql => format!("`{}`", name.replace('`', "``")),
        }
    }

    /// Reads the table and converts each column to the one form that the rest of the query expects.
    fn scan(&self, plan: &Plan) -> String {
        let columns: Vec<_> = plan
            .scan
            .iter()
            .map(|c| {
                let name = format!("t.{}", self.quote(&c.source));
                let value = match (self.dialect, c.ty) {
                    (Dialect::Sqlite, _) => sqlite::scan_column(&name, c.ty),
                    (Dialect::Postgres, ScalarType::Dynamic) => format!("NULLIF(CAST({name} AS jsonb), 'null')"),
                    (Dialect::MySql, ScalarType::Dynamic) => format!("NULLIF({name}, CAST('null' AS JSON))"),
                    (_, ScalarType::Long) => name,
                    (Dialect::Postgres, ScalarType::Bool) => name,
                    (Dialect::Postgres, ScalarType::Real) => format!("CAST({name} AS double precision)"),
                    // Casting text to text does nothing, so Postgres can still use an index.
                    (Dialect::Postgres, ScalarType::String) => format!("CAST({name} AS text)"),
                    (Dialect::Postgres, _) => format!("CAST({name} AS timestamptz)"),
                    (Dialect::MySql, ScalarType::Bool) => format!("({name} <> 0)"),
                    (Dialect::MySql, ScalarType::Real) => format!("CAST({name} AS DOUBLE)"),
                    // The default collations ignore case, accents, and trailing spaces.
                    (Dialect::MySql, ScalarType::String) => exact_text(&name),
                    (Dialect::MySql, _) => name,
                };
                format!("{value} AS c{}", c.id)
            })
            .collect();
        let source: Vec<_> = plan.source.iter().map(|part| self.quote(part)).collect();
        format!("SELECT {} FROM {} AS t", columns.join(", "), source.join("."))
    }

    fn param(&mut self, value: Value) -> String {
        self.params.push(value);
        PLACEHOLDER.to_owned()
    }

    fn limit(&mut self, rows: i64) -> String {
        let param = self.param(Value::Long(rows));
        if self.is_postgres() {
            format!("CAST({param} AS bigint)")
        } else {
            param
        }
    }

    fn order_by(&self, order: &[OrderColumn]) -> String {
        let mut keys = Vec::new();
        for column in order {
            let name = &column.name;
            let direction = if column.descending { "DESC" } else { "ASC" };
            if self.dialect != Dialect::MySql {
                // Compare text by code point, like KQL, and not by the database's locale.
                let collate = if self.is_postgres() && column.ty == ScalarType::String { " COLLATE \"C\"" } else { "" };
                let nulls = if column.nulls_first { "FIRST" } else { "LAST" };
                keys.push(format!("{name}{collate} {direction} NULLS {nulls}"));
            } else {
                // MySQL treats null as the smallest value.
                if column.nulls_first == column.descending {
                    let nulls = if column.nulls_first { "DESC" } else { "ASC" };
                    keys.push(format!("{name} IS NULL {nulls}"));
                }
                keys.push(format!("{name} {direction}"));
            }
        }
        if keys.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", keys.join(", "))
        }
    }

    fn aggregate(&mut self, aggregate: &Aggregate) -> String {
        match aggregate {
            Aggregate::Count => "COUNT(*)".into(),
            Aggregate::AvgTimespan(e) => {
                let (sum, count) = (self.sum(e), self.value(e));
                let divide = if self.dialect == Dialect::MySql { "DIV" } else { "/" };
                format!("({sum} {divide} NULLIF(COUNT({count}), 0))")
            }
            Aggregate::Sum(e) => self.sum(e),
            Aggregate::CountIf(e) => format!("COUNT(CASE WHEN {} THEN 1 END)", self.truth(e)),
            Aggregate::CountDistinct(e) => format!("COUNT(DISTINCT {})", self.checked(e)),
            Aggregate::Avg(e) => format!("AVG({})", self.value(e)),
            Aggregate::Min(e) => format!("MIN({})", self.checked(e)),
            Aggregate::Max(e) => format!("MAX({})", self.checked(e)),
        }
    }

    fn sum(&mut self, e: &Expr) -> String {
        if e.ty == ScalarType::Real {
            let zero = if self.dialect == Dialect::Sqlite { "0.0" } else { "0" };
            return format!("COALESCE(SUM({}), {zero})", self.value(e));
        }
        match self.dialect {
            Dialect::Postgres => format!("CAST(COALESCE(SUM({}), 0) AS bigint)", self.value(e)),
            // SQLite reports an error itself if an integer sum overflows.
            Dialect::Sqlite => format!("COALESCE(SUM({}), 0)", self.value(e)),
            Dialect::MySql => {
                // A MySQL cast silently clamps a sum that is too large. Adding the limit again
                // in that case makes MySQL report an overflow instead.
                let mut sum = || format!("SUM({})", self.value(e));
                let (a, b, c) = (sum(), sum(), sum());
                format!(
                    "(CAST(COALESCE({a}, 0) AS SIGNED) + CASE WHEN {b} > 9223372036854775807 THEN 9223372036854775807 \
                     WHEN {c} < -9223372036854775808 THEN -9223372036854775807 ELSE 0 END)"
                )
            }
        }
    }

    fn literal(&mut self, literal: &Literal) -> String {
        let postgres = self.is_postgres();
        match literal {
            Literal::Bool(v) => {
                let p = self.param(Value::Bool(*v));
                if postgres {
                    format!("CAST({p} AS boolean)")
                } else {
                    format!("CAST({p} AS SIGNED)")
                }
            }
            Literal::Long(v) | Literal::Timespan(v) => {
                let p = self.param(Value::Long(*v));
                if postgres {
                    format!("CAST({p} AS bigint)")
                } else {
                    format!("CAST({p} AS SIGNED)")
                }
            }
            Literal::Real(v) => {
                let p = self.param(Value::Real(*v));
                if postgres {
                    format!("CAST({p} AS double precision)")
                } else {
                    format!("CAST({p} AS DOUBLE)")
                }
            }
            Literal::String(v) => {
                let p = self.param(Value::String(v.clone()));
                if postgres {
                    format!("CAST({p} AS text)")
                } else {
                    exact_text(&p)
                }
            }
            Literal::DateTime(v) => {
                let text = format_datetime(*v);
                if postgres {
                    let p = self.param(Value::String(format!("{text}+00")));
                    format!("CAST(CAST({p} AS text) AS timestamptz)")
                } else {
                    let p = self.param(Value::String(text));
                    format!("CAST({p} AS DATETIME(6))")
                }
            }
        }
    }

    /// Writes a condition where null and false have the same effect. This allows simpler SQL
    /// than [`Self::value`], and the databases can use indexes for it.
    fn truth(&mut self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::And(items) if !items.is_empty() => {
                let items = items.iter().map(|i| self.truth(i)).collect();
                self.join(items, "AND")
            }
            ExprKind::Or(items) if !items.is_empty() => {
                let items = items.iter().map(|i| self.truth(i)).collect();
                self.join(items, "OR")
            }
            ExprKind::Equal { left, right, negated } => {
                let (l, r) = (self.checked(left), self.checked(right));
                if *negated {
                    self.null_safe_equal(&l, &r, true)
                } else {
                    format!("({l} = {r})")
                }
            }
            ExprKind::In { item, list, negated: false } => self.in_list(item, list, false),
            _ => self.value(e),
        }
    }

    fn join(&self, items: Vec<String>, operator: &str) -> String {
        if self.dialect == Dialect::Sqlite {
            return sqlite::balance(items, &|l, r| format!("({l} {operator} {r})"));
        }
        format!("({})", items.join(&format!(" {operator} ")))
    }

    fn null_safe_equal(&self, l: &str, r: &str, negated: bool) -> String {
        match (self.dialect, negated) {
            (Dialect::Postgres, false) => format!("({l} IS NOT DISTINCT FROM {r})"),
            (Dialect::Postgres, true) => format!("({l} IS DISTINCT FROM {r})"),
            (Dialect::MySql, false) => format!("({l} <=> {r})"),
            (Dialect::Sqlite, false) => format!("({l} IS {r})"),
            (Dialect::Sqlite, true) => format!("({l} IS NOT {r})"),
            (Dialect::MySql, true) => format!("(NOT ({l} <=> {r}))"),
        }
    }

    fn in_list(&mut self, item: &Expr, list: &[Expr], negated: bool) -> String {
        let item = self.checked(item);
        let not = if negated { "NOT " } else { "" };
        format!("({item} {not}IN ({}))", self.values(list))
    }

    fn values(&mut self, items: &[Expr]) -> String {
        items.iter().map(|e| self.value(e)).collect::<Vec<_>>().join(", ")
    }

    /// Writes text with null replaced by an empty string.
    fn text(&mut self, e: &Expr) -> String {
        let value = self.value(e);
        if e.is_literal() {
            value
        } else {
            format!("COALESCE({value}, '')")
        }
    }

    /// Writes an operand of `long` arithmetic.
    fn operand(&mut self, e: &Expr) -> String {
        let value = self.value(e);
        // A Postgres `integer` column would overflow at 32 bits.
        if self.is_postgres() && e.ty == ScalarType::Long && matches!(e.kind, ExprKind::Column(_)) {
            format!("CAST({value} AS bigint)")
        } else {
            value
        }
    }

    fn divisor(&mut self, e: &Expr) -> String {
        let value = self.operand(e);
        match e.kind {
            ExprKind::Literal(Literal::Long(v)) if v != 0 => value,
            _ => format!("NULLIF({value}, 0)"),
        }
    }

    /// Writes an expression with exactly the null behavior that the plan defines.
    fn value(&mut self, e: &Expr) -> String {
        if self.dialect == Dialect::Sqlite {
            if let Some(sql) = self.sqlite_value(e) {
                return sql;
            }
        }
        let postgres = self.is_postgres();
        match &e.kind {
            ExprKind::Column(id) => format!("c{id}"),
            ExprKind::Literal(literal) => self.literal(literal),
            ExprKind::Now => if postgres { "now()" } else { "UTC_TIMESTAMP(6)" }.into(),
            ExprKind::And(items) if items.is_empty() => "(1 = 1)".into(),
            ExprKind::Or(items) if items.is_empty() => "(1 = 0)".into(),
            ExprKind::And(items) => {
                let items = items.iter().map(|i| self.value(i)).collect();
                self.join(items, "AND")
            }
            ExprKind::Or(items) => {
                let items = items.iter().map(|i| self.value(i)).collect();
                self.join(items, "OR")
            }
            ExprKind::Not(inner) => format!("(NOT {})", self.value(inner)),
            ExprKind::Equal { left, right, negated } => {
                if left.is_literal() || right.is_literal() {
                    let (l, r) = (self.checked(left), self.checked(right));
                    return self.null_safe_equal(&l, &r, *negated);
                }
                let (l, r) = (self.checked(left), self.checked(right));
                let nulls = format!("{l} IS NULL AND {r} IS NULL");
                let (l, r) = (self.checked(left), self.checked(right));
                format!("(CASE WHEN {nulls} THEN NULL ELSE {} END)", self.null_safe_equal(&l, &r, *negated))
            }
            ExprKind::In { item, list, negated } => {
                let test = self.in_list(item, list, *negated);
                format!("COALESCE({test}, {})", if *negated { "TRUE" } else { "FALSE" })
            }
            ExprKind::Compare { op, left, right } => {
                let op = match op {
                    CompareOp::Lt => "<",
                    CompareOp::Le => "<=",
                    CompareOp::Gt => ">",
                    CompareOp::Ge => ">=",
                };
                format!("({} {op} {})", self.checked(left), self.checked(right))
            }
            ExprKind::Between { item, low, high } => {
                format!("({} BETWEEN {} AND {})", self.checked(item), self.checked(low), self.checked(high))
            }
            ExprKind::Text { op: TextOp::Contains, left, right } => {
                if postgres {
                    format!("(strpos({}, {}) > 0)", self.text(left), self.text(right))
                } else {
                    let needle_first = (self.text(right), self.text(left));
                    format!("(LOCATE({}, {}) > 0)", needle_first.0, needle_first.1)
                }
            }
            ExprKind::Text { op, left, right } => {
                let side = if *op == TextOp::StartsWith { "LEFT" } else { "RIGHT" };
                let (text, part, same) = (self.text(left), self.text(right), self.text(right));
                format!("({side}({text}, CHAR_LENGTH({part})) = {same})")
            }
            ExprKind::FoldCase { text, letters } => {
                let mut value = self.value(text);
                if postgres {
                    // In the C collation, LOWER converts only ASCII letters.
                    return format!("LOWER({value} COLLATE \"C\")");
                }
                // MySQL has no ASCII-only LOWER, and its REPLACE is case-sensitive.
                for letter in letters.chars() {
                    value = format!("REPLACE({value}, '{letter}', '{}')", letter.to_ascii_lowercase());
                }
                value
            }
            ExprKind::IsNull(inner) => format!("({} IS NULL)", self.value(inner)),
            ExprKind::Path { base, steps } => self.path(base, steps),
            ExprKind::Convert(inner) => self.convert(inner, e.ty),
            ExprKind::Scalar(inner) => self.scalar(inner, e.ty),
            ExprKind::IsEmpty(inner) if inner.ty == ScalarType::Dynamic => self.empty_json(inner),
            ExprKind::IsEmpty(inner) => format!("({} = '')", self.text(inner)),
            ExprKind::Negate(inner) => format!("(- {})", self.operand(inner)),
            ExprKind::ToReal(inner) => {
                format!("CAST({} AS {})", self.value(inner), if postgres { "double precision" } else { "DOUBLE" })
            }
            ExprKind::FromUnits { value, unit } => self.stored_time(value, *unit, e.ty),
            ExprKind::FromText(value) => self.stored_bool(value),
            ExprKind::ToUnits { value, unit, round_up } => self.time_units(value, *unit, *round_up),
            ExprKind::Arith { op: ArithOp::Mod, left, right } => {
                let (l, a, b, c) = (self.operand(left), self.divisor(right), self.divisor(right), self.divisor(right));
                format!("((({l} % {a}) + ABS({b})) % ABS({c}))")
            }
            ExprKind::Arith { op, left, right } => {
                let l = self.operand(left);
                let r = if *op == ArithOp::Div { self.divisor(right) } else { self.operand(right) };
                let symbol = match op {
                    ArithOp::Add => "+",
                    ArithOp::Sub => "-",
                    ArithOp::Mul => "*",
                    ArithOp::Div if self.dialect == Dialect::MySql && e.ty == ScalarType::Long => "DIV",
                    _ => "/",
                };
                format!("({l} {symbol} {r})")
            }
            ExprKind::AddTime { time, span } => {
                let time = self.value(time);
                if postgres {
                    format!("({time} + {})", self.interval(span))
                } else {
                    format!("({time} + INTERVAL {} MICROSECOND)", self.value(span))
                }
            }
            ExprKind::TimeBetween { left, right } => {
                if postgres {
                    let (l, r) = (self.value(left), self.value(right));
                    format!("CAST(EXTRACT(EPOCH FROM ({l} - {r})) * 1000000 AS bigint)")
                } else {
                    let (r, l) = (self.value(right), self.value(left));
                    format!("TIMESTAMPDIFF(MICROSECOND, {r}, {l})")
                }
            }
            ExprKind::Bin { value, size } => self.bin(value, size),
            ExprKind::If { condition, then, otherwise } => {
                let condition = self.truth(condition);
                format!("(CASE WHEN {condition} THEN {} ELSE {} END)", self.value(then), self.value(otherwise))
            }
            ExprKind::Coalesce(items) => call("COALESCE", items.iter().map(|i| self.value(i)).collect()),
            ExprKind::TextLength(inner) => format!("CHAR_LENGTH({})", self.text(inner)),
            ExprKind::Concat(items) => call("CONCAT", items.iter().map(|i| self.text(i)).collect()),
        }
    }

    /// Converts a timespan to a Postgres interval.
    fn interval(&mut self, span: &Expr) -> String {
        // Postgres multiplies an interval by a 64-bit floating-point number, which holds every
        // integer up to 2^53.
        const MAX_EXACT: u64 = 1 << 53;
        let literal = match &span.kind {
            ExprKind::Negate(inner) => &inner.kind,
            kind => kind,
        };
        if matches!(literal, ExprKind::Literal(Literal::Timespan(v)) if v.unsigned_abs() <= MAX_EXACT) {
            return format!("{} * INTERVAL '1 microsecond'", self.value(span));
        }
        // An hour is a multiple of 2^10 microseconds, so the product needs at most 53 bits for
        // every 64-bit timespan. The remainder is always small.
        let (hours, rest) = (self.value(span), self.value(span));
        format!("(({hours} / 3600000000) * INTERVAL '1 hour' + ({rest} % 3600000000) * INTERVAL '1 microsecond')")
    }

    fn stored_time(&mut self, value: &Expr, unit: TimeUnit, ty: ScalarType) -> String {
        let micros = unit.micros();
        if ty == ScalarType::Timespan {
            let value = self.operand(value);
            return if micros == 1 { value } else { format!("({value} * {micros})") };
        }
        let postgres = self.is_postgres();
        let mut in_range = || {
            let (low, high) = datetime_range(unit);
            let (test, then, otherwise) = (self.operand(value), self.operand(value), self.operand(value));
            // Outside the range, the multiplication makes the database report an overflow.
            format!(
                "(CASE WHEN {test} BETWEEN {low} AND {high} THEN {then} ELSE {otherwise} * 9223372036854775807 END)"
            )
        };
        if !postgres {
            let value = in_range();
            let value = if micros == 1 { value } else { format!("{value} * {micros}") };
            return format!("TIMESTAMPADD(MICROSECOND, {value}, CAST('1970-01-01 00:00:00' AS DATETIME(6)))");
        }
        let epoch = "TIMESTAMPTZ '1970-01-01 00:00:00+00'";
        let per_second = MICROS_PER_SECOND / micros;
        if per_second == 1 {
            return format!("({epoch} + {} * INTERVAL '1 second')", in_range());
        }
        // Postgres multiplies an interval by a floating-point number. Splitting off the whole
        // seconds keeps both numbers small enough to be exact.
        let (whole, rest) = (in_range(), in_range());
        let name = if unit == TimeUnit::Milliseconds { "millisecond" } else { "microsecond" };
        format!(
            "({epoch} + ({whole} / {per_second}) * INTERVAL '1 second' + ({rest} % {per_second}) * INTERVAL '1 {name}')"
        )
    }

    fn stored_bool(&mut self, value: &Expr) -> String {
        let (yes, no, other, again) = (self.value(value), self.value(value), self.value(value), self.value(value));
        // Reading the column again stops the databases from computing the error before they need it.
        let (t, f, fail) = match self.dialect {
            Dialect::Postgres => (
                "TRUE",
                "FALSE",
                format!(
                    "CAST(CAST('KayCue found a stored Boolean that is not true or false' || LEFT({again}, 0) AS integer) \
                     AS boolean)"
                ),
            ),
            Dialect::MySql => ("TRUE", "FALSE", format!("(9223372036854775807 + (1 + LENGTH({again})))")),
            Dialect::Sqlite => ("1", "0", sqlite::FAIL.to_owned()),
        };
        format!(
            "(CASE WHEN {yes} = 'true' THEN {t} WHEN {no} = 'false' THEN {f} WHEN {other} IS NOT NULL THEN {fail} END)"
        )
    }

    fn time_units(&mut self, value: &Expr, unit: TimeUnit, round_up: bool) -> String {
        let micros = unit.micros();
        let mut since_1970 = || {
            let value = self.checked(value);
            let count = match self.dialect {
                Dialect::Postgres => format!("CAST(EXTRACT(EPOCH FROM {value}) * 1000000 AS bigint)"),
                Dialect::MySql => {
                    format!("TIMESTAMPDIFF(MICROSECOND, CAST('1970-01-01 00:00:00' AS DATETIME(6)), {value})")
                }
                Dialect::Sqlite => value,
            };
            if round_up && micros > 1 {
                format!("({count} + {})", micros - 1)
            } else {
                count
            }
        };
        if micros == 1 {
            return since_1970();
        }
        // Division truncates toward zero, so the remainder is removed first.
        let (count, again) = (since_1970(), since_1970());
        let divide = if self.dialect == Dialect::MySql { "DIV" } else { "/" };
        format!("(({count} - ((({again} % {micros}) + {micros}) % {micros})) {divide} {micros})")
    }

    fn bin(&mut self, value: &Expr, size: &Expr) -> String {
        match (value.ty, self.is_postgres()) {
            (ScalarType::DateTime, true) => {
                let (s, v) = (self.interval(size), self.value(value));
                format!("date_bin({s}, {v}, TIMESTAMPTZ '0001-01-01 00:00:00+00')")
            }
            (ScalarType::DateTime, false) => {
                let (v, w, s) = (self.value(value), self.value(value), self.value(size));
                format!("({v} - INTERVAL (TIMESTAMPDIFF(MICROSECOND, '0001-01-01', {w}) % {s}) MICROSECOND)")
            }
            (ScalarType::Real, _) => {
                let (v, a, b) = (self.value(value), self.value(size), self.value(size));
                format!("(FLOOR({v} / {a}) * {b})")
            }
            _ => {
                let (v, w) = (self.operand(value), self.operand(value));
                let (a, b, c) = (self.value(size), self.value(size), self.value(size));
                format!("({v} - ((({w} % {a}) + {b}) % {c}))")
            }
        }
    }
}

/// The first and last number of units that is a supported datetime.
fn datetime_range(unit: TimeUnit) -> (i64, i64) {
    // The first one is a whole number of every unit.
    (MIN_DATETIME / unit.micros(), MAX_DATETIME.div_euclid(unit.micros()))
}

/// Makes MySQL compare text exactly, whatever the character set and collation of the value.
fn exact_text(value: &str) -> String {
    format!("CONVERT({value} USING utf8mb4) COLLATE utf8mb4_0900_bin")
}

/// Calls a function whose arguments can be grouped freely. Databases limit how many arguments
/// one call can have: 100 in Postgres, and 127 in SQLite.
fn call(function: &str, mut arguments: Vec<String>) -> String {
    const MAX_ARGUMENTS: usize = 50;
    while arguments.len() > MAX_ARGUMENTS {
        arguments = arguments
            .chunks(MAX_ARGUMENTS)
            .map(|group| match group {
                // COALESCE needs at least two arguments in SQLite.
                [only] => only.clone(),
                _ => format!("{function}({})", group.join(", ")),
            })
            .collect();
    }
    format!("{function}({})", arguments.join(", "))
}
