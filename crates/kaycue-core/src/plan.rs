//! The checked query, independent of any database.
//!
//! This is the boundary between KQL and the backends. Everything here has a KQL meaning
//! that a backend must reproduce exactly, and nothing here assumes SQL. Backends cannot
//! reject a plan, because a query that is valid on one database must be valid on all.

pub(crate) use crate::ast::{Literal, PathStep, TextOp};
use std::collections::BTreeSet;

use crate::types::{ScalarType, TimeUnit};

/// Identifies a column within one plan. Ids are never reused, so names cannot collide.
pub(crate) type ColumnId = usize;

#[derive(Debug)]
pub(crate) struct Plan {
    pub source: Vec<String>,
    pub scan: Vec<ScanColumn>,
    pub steps: Vec<Step>,
    /// The visible result: a name and the column that supplies it. Ids can repeat.
    pub output: Vec<OutputColumn>,
    /// Identifies the table row behind each result row. The result has it after the visible columns.
    pub key: Option<OutputColumn>,
}

impl Plan {
    /// Removes the conversions of stored values that nothing uses. A value that cannot be converted
    /// must not fail a query that does not read it, and the databases disagree about whether they
    /// compute an unused column.
    pub fn remove_unused_conversions(&mut self) {
        let mut used: BTreeSet<ColumnId> = self.output.iter().chain(&self.key).map(|c| c.id).collect();
        for step in &self.steps {
            match step {
                Step::Filter(e) => e.collect_columns(&mut used),
                Step::Compute(columns) => columns.iter().for_each(|(_, e)| e.collect_columns(&mut used)),
                Step::Sort(keys) => keys.iter().for_each(|k| k.expr.collect_columns(&mut used)),
                Step::Limit(_) => {}
                Step::Aggregate { keys, aggregates } => {
                    used.extend(keys);
                    for (_, aggregate) in aggregates {
                        match aggregate {
                            Aggregate::Count => {}
                            Aggregate::CountIf(e)
                            | Aggregate::CountDistinct(e)
                            | Aggregate::Sum(e)
                            | Aggregate::Avg(e)
                            | Aggregate::AvgTimespan(e)
                            | Aggregate::Min(e)
                            | Aggregate::Max(e) => e.collect_columns(&mut used),
                        }
                    }
                }
            }
        }
        for step in &mut self.steps {
            if let Step::Compute(columns) = step {
                columns.retain(|(id, e)| {
                    !matches!(e.kind, ExprKind::FromUnits { .. } | ExprKind::FromText(_)) || used.contains(id)
                });
            }
        }
        self.steps.retain(|step| !matches!(step, Step::Compute(columns) if columns.is_empty()));
    }
}

#[derive(Debug)]
pub(crate) struct ScanColumn {
    pub id: ColumnId,
    /// The name in the database.
    pub source: String,
    pub ty: ScalarType,
}

#[derive(Debug, Clone)]
pub(crate) struct OutputColumn {
    pub name: String,
    pub id: ColumnId,
    pub ty: ScalarType,
}

#[derive(Debug)]
pub(crate) enum Step {
    /// Keeps rows for which the expression is true. Null does not keep a row.
    Filter(Expr),
    /// Adds columns to the ones that already exist.
    Compute(Vec<(ColumnId, Expr)>),
    /// Groups rows. Only the keys and aggregates exist afterwards. Without keys, the
    /// result is always exactly one row.
    Aggregate {
        keys: Vec<ColumnId>,
        aggregates: Vec<(ColumnId, Aggregate)>,
    },
    /// Defines the row order until the next `Aggregate` or `Sort`, including in the final result.
    Sort(Vec<SortKey>),
    Limit(i64),
}

#[derive(Debug)]
pub(crate) struct SortKey {
    pub expr: Expr,
    pub descending: bool,
    pub nulls_first: bool,
}

/// All aggregates except `Count` ignore nulls.
#[derive(Debug)]
pub(crate) enum Aggregate {
    Count,
    CountIf(Expr),
    CountDistinct(Expr),
    /// Zero when there are no values. A `long` or `timespan` sum that does not fit in 64 bits is
    /// an error.
    Sum(Expr),
    /// The argument is always `real`.
    Avg(Expr),
    /// The mean of timespans, cut off toward zero. Null when there are no values. It is an error if
    /// their sum does not fit in 64 bits.
    AvgTimespan(Expr),
    Min(Expr),
    Max(Expr),
}

#[derive(Debug, Clone)]
pub(crate) struct Expr {
    pub kind: ExprKind,
    pub ty: ScalarType,
    /// An upper bound on how much text any backend writes for this expression, including
    /// the columns it uses. Databases may expand those inline.
    pub cost: u64,
    /// Whether this is integer arithmetic that nothing has checked for overflow yet. SQLite does
    /// not report an overflow, so its backend adds a check, which repeats the expression.
    pub may_overflow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompareOp {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArithOp {
    Add,
    Sub,
    Mul,
    /// Truncates toward zero for `long`. Dividing by zero gives null.
    Div,
    /// `long` only. The result is never negative. A zero divisor gives null.
    Mod,
}

/// Unless noted, an operation on null gives null.
#[derive(Debug, Clone)]
pub(crate) enum ExprKind {
    Column(ColumnId),
    Literal(Literal),
    Now,
    /// Three-valued logic. An empty `And` is true, and an empty `Or` is false.
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    /// Equality of a null and a non-null value is false, and of two nulls is null.
    /// When `negated`, the first case is true instead.
    Equal {
        left: Box<Expr>,
        right: Box<Expr>,
        negated: bool,
    },
    /// The list holds only literals. A null item is not in any list.
    In {
        item: Box<Expr>,
        list: Vec<Expr>,
        negated: bool,
    },
    Compare {
        op: CompareOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Inclusive at both ends.
    Between {
        item: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
    },
    /// Case-sensitive. A null counts as an empty string, so the result is never null.
    Text {
        op: TextOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Converts ASCII letters to lower case. The listed upper-case letters must be converted,
    /// and it does not matter whether other ASCII letters are.
    FoldCase {
        text: Box<Expr>,
        letters: String,
    },
    IsNull(Box<Expr>),
    /// Null, an empty string, or a `dynamic` that holds an empty string.
    IsEmpty(Box<Expr>),
    Negate(Box<Expr>),
    Arith {
        op: ArithOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    ToReal(Box<Expr>),
    /// The stored integer `value` times the unit, in microseconds. The type is `datetime` or
    /// `timespan`. For a datetime, a value outside 0001-01-01 to 9999-12-31T23:59:59.999999
    /// makes the query fail. On SQLite, a value that is not an integer makes the query fail.
    FromUnits {
        value: Box<Expr>,
        unit: TimeUnit,
    },
    /// The Boolean that a stored text means. Every text except `true` and `false` makes the query fail.
    FromText(Box<Expr>),
    /// A datetime's microseconds since 1970-01-01, divided by the unit, as a `long`. Rounds down,
    /// or up if `round_up`.
    ToUnits {
        value: Box<Expr>,
        unit: TimeUnit,
        round_up: bool,
    },
    /// Adds a timespan to a datetime.
    AddTime {
        time: Box<Expr>,
        span: Box<Expr>,
    },
    /// The timespan between two datetimes.
    TimeBetween {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Rounds down to a multiple of a positive literal. Datetime multiples count from 0001-01-01.
    Bin {
        value: Box<Expr>,
        size: Box<Expr>,
    },
    /// Takes `otherwise` when the condition is false or null.
    If {
        condition: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    Coalesce(Vec<Expr>),
    /// The value inside a `dynamic` value, as a `dynamic`. A key works only on an object, and an
    /// index only on an array. Everything else gives null, and so does a JSON null.
    Path {
        base: Box<Expr>,
        steps: Vec<PathStep>,
    },
    /// Converts a `dynamic` value to `string`, `long`, `real`, or `bool`.
    ///
    /// Kusto's documentation does not define every case. The query fails for those, because every
    /// result could be wrong. A number that is whole, such as `1.0` or `1e3`, counts as an integer.
    ///
    /// - `string`: a string, a Boolean, an integer, or a real that has at most 15 digits and needs
    ///   no exponent. Null gives an empty string. Everything else fails.
    /// - `long`: an integer, or a string that holds one. An integer that does not fit gives null.
    ///   A fraction, a Boolean, and a string with another form of number fail. The rest gives null.
    /// - `real`: a number, or a string that holds one. A Boolean, and a string with an unusual form
    ///   of number fail. The rest gives null.
    /// - `bool`: a Boolean, or a string that is exactly `true` or `false`. An integer is true
    ///   unless it is 0. A fraction, and a string that looks like a number or differs from `true`
    ///   and `false` only in case or spaces fail. The rest gives null.
    Convert(Box<Expr>),
    /// The value of a `dynamic` for a comparison without a conversion, as a `string` or `bool`.
    ///
    /// - `string`: the text if the value is a string, and null for everything else.
    /// - `bool`: a Boolean is itself. A number, and a string that looks like a number or a Boolean
    ///   make the query fail, because Kusto's documentation does not say how it compares them.
    ///   Everything else is null.
    Scalar(Box<Expr>),
    /// Counts Unicode code points. A null counts as an empty string.
    TextLength(Box<Expr>),
    /// A null counts as an empty string.
    Concat(Vec<Expr>),
}

impl Expr {
    pub fn new(kind: ExprKind, ty: ScalarType) -> Self {
        let sum = |items: &[Expr]| items.iter().fold(0_u64, |total, e| total.saturating_add(e.cost));
        let checked = |e: &Expr| e.cost.saturating_mul(if e.may_overflow { 2 } else { 1 });
        let repeat = |operands: &[(u64, u64)]| {
            operands.iter().fold(0_u64, |total, (times, cost)| total.saturating_add(cost.saturating_mul(*times)))
        };
        // The factor is how often the most verbose backend repeats each operand.
        let operands = match &kind {
            ExprKind::Column(_) | ExprKind::Literal(_) | ExprKind::Now => 0,
            ExprKind::And(items) | ExprKind::Or(items) | ExprKind::Coalesce(items) | ExprKind::Concat(items) => {
                sum(items)
            }
            ExprKind::In { item, list, .. } => checked(item).saturating_add(sum(list)),
            ExprKind::Equal { left, right, .. } => repeat(&[(2, checked(left)), (2, checked(right))]),
            ExprKind::Arith { op: ArithOp::Mod, left, right } => repeat(&[(2, checked(left)), (3, checked(right))]),
            ExprKind::Text { left, right, .. } => repeat(&[(2, left.cost), (3, right.cost)]),
            ExprKind::Compare { left, right, .. } => repeat(&[(1, checked(left)), (1, checked(right))]),
            ExprKind::Arith { left, right, .. } | ExprKind::TimeBetween { left, right } => {
                left.cost.saturating_add(right.cost)
            }
            ExprKind::Between { item, low, high } => {
                repeat(&[(1, checked(item)), (1, checked(low)), (1, checked(high))])
            }
            ExprKind::AddTime { time, span } => repeat(&[(1, time.cost), (2, span.cost)]),
            ExprKind::Bin { value, size } if size.ty == ScalarType::Real => repeat(&[(5, value.cost), (6, size.cost)]),
            ExprKind::Bin { value, size } => repeat(&[(3, value.cost), (3, size.cost)]),
            ExprKind::If { condition, then, otherwise } => {
                condition.cost.saturating_add(then.cost).saturating_add(otherwise.cost)
            }
            ExprKind::ToReal(e) => checked(e),
            ExprKind::FromUnits { value, .. } => repeat(&[(6, value.cost)]),
            ExprKind::FromText(e) => repeat(&[(4, e.cost)]),
            ExprKind::ToUnits { value, .. } => repeat(&[(2, checked(value))]),
            ExprKind::FoldCase { text, .. } => text.cost.saturating_add(26),
            // MySQL tests the type of each value that has an index.
            ExprKind::Path { base, steps } => {
                let indexes = steps.iter().filter(|s| matches!(s, PathStep::Index(_))).count() as u64;
                repeat(&[(1 + indexes, base.cost)])
            }
            ExprKind::Scalar(e) if ty == ScalarType::String => repeat(&[(2, e.cost)]),
            ExprKind::Convert(e) | ExprKind::Scalar(e) => repeat(&[(crate::sql::CONVERT_COPIES, e.cost)]),
            ExprKind::IsEmpty(e) => repeat(&[(2, e.cost)]),
            ExprKind::Not(e) | ExprKind::IsNull(e) | ExprKind::Negate(e) | ExprKind::TextLength(e) => e.cost,
        };
        let is_integer = matches!(ty, ScalarType::Long | ScalarType::DateTime | ScalarType::Timespan);
        let may_overflow = is_integer
            && match &kind {
                ExprKind::Arith { op: ArithOp::Mod, .. } => false,
                ExprKind::Arith { .. }
                | ExprKind::Negate(_)
                | ExprKind::AddTime { .. }
                | ExprKind::TimeBetween { .. }
                | ExprKind::Bin { .. } => true,
                // The range check of a datetime leaves no room for an overflow.
                ExprKind::FromUnits { unit, .. } => ty == ScalarType::Timespan && unit.micros() > 1,
                ExprKind::If { then, otherwise, .. } => then.may_overflow || otherwise.may_overflow,
                ExprKind::Coalesce(items) => items.iter().any(|i| i.may_overflow),
                _ => false,
            };
        Expr { kind, ty, cost: operands.saturating_add(1), may_overflow }
    }

    pub fn literal(literal: Literal) -> Self {
        let ty = match literal {
            Literal::Bool(_) => ScalarType::Bool,
            Literal::Long(_) => ScalarType::Long,
            Literal::Real(_) => ScalarType::Real,
            Literal::String(_) => ScalarType::String,
            Literal::DateTime(_) => ScalarType::DateTime,
            Literal::Timespan(_) => ScalarType::Timespan,
        };
        Expr::new(ExprKind::Literal(literal), ty)
    }

    pub fn is_literal(&self) -> bool {
        matches!(self.kind, ExprKind::Literal(_))
    }

    /// Adds every column that this expression reads.
    fn collect_columns(&self, found: &mut BTreeSet<ColumnId>) {
        match &self.kind {
            ExprKind::Column(id) => {
                found.insert(*id);
            }
            ExprKind::Literal(_) | ExprKind::Now => {}
            ExprKind::And(items) | ExprKind::Or(items) | ExprKind::Coalesce(items) | ExprKind::Concat(items) => {
                items.iter().for_each(|e| e.collect_columns(found));
            }
            // The list holds only literals.
            ExprKind::In { item: e, .. }
            | ExprKind::Not(e)
            | ExprKind::FoldCase { text: e, .. }
            | ExprKind::IsNull(e)
            | ExprKind::IsEmpty(e)
            | ExprKind::Negate(e)
            | ExprKind::ToReal(e)
            | ExprKind::FromUnits { value: e, .. }
            | ExprKind::FromText(e)
            | ExprKind::ToUnits { value: e, .. }
            | ExprKind::Path { base: e, .. }
            | ExprKind::Convert(e)
            | ExprKind::Scalar(e)
            | ExprKind::TextLength(e) => e.collect_columns(found),
            ExprKind::Equal { left: a, right: b, .. }
            | ExprKind::Compare { left: a, right: b, .. }
            | ExprKind::Text { left: a, right: b, .. }
            | ExprKind::Arith { left: a, right: b, .. }
            | ExprKind::AddTime { time: a, span: b }
            | ExprKind::TimeBetween { left: a, right: b }
            | ExprKind::Bin { value: a, size: b } => {
                a.collect_columns(found);
                b.collect_columns(found);
            }
            ExprKind::Between { item: a, low: b, high: c } | ExprKind::If { condition: a, then: b, otherwise: c } => {
                a.collect_columns(found);
                b.collect_columns(found);
                c.collect_columns(found);
            }
        }
    }

    /// Whether this is a time calculation that uses no columns, so that its value is the same for
    /// every row. Other expressions without columns also give false.
    pub fn is_constant_time(&self) -> bool {
        match &self.kind {
            ExprKind::Literal(_) | ExprKind::Now => true,
            ExprKind::Negate(e) => e.is_constant_time(),
            ExprKind::AddTime { time: left, span: right }
            | ExprKind::TimeBetween { left, right }
            | ExprKind::Arith { left, right, .. } => left.is_constant_time() && right.is_constant_time(),
            _ => false,
        }
    }
}
