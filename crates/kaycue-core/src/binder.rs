//! Resolves names, applies the access policy, checks types, and builds the plan.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::ast::{self, BinaryOp, Literal, NamedExpr, OpKind, TextOp};
use crate::catalog;
use crate::diagnostic::{Diagnostic, DiagnosticCode, Span};
use crate::plan::*;
use crate::schema::{check_column_name, AccessPolicy, Column, ConfigError, KnownPath, RowFilter, Schema, Table};
use crate::types::{ScalarType, Storage, TimeUnit, Value};

/// MySQL allows about 60 nested subqueries, and each step needs one.
const MAX_STEPS: usize = 40;
/// Keeps the generated text small and the parameter count under the databases' limit of 65,535.
const MAX_COST: u64 = 20_000;

#[derive(Debug, Clone)]
pub(crate) struct ScopeColumn {
    pub name: String,
    pub ty: ScalarType,
    pub id: ColumnId,
    /// The declared paths inside a dynamic value, for the editor.
    pub paths: Arc<[KnownPath]>,
}

/// The columns that are visible at one point in the pipeline.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    pub columns: Vec<ScopeColumn>,
    /// An earlier error makes this list unreliable, so unknown columns are not reported.
    pub uncertain: bool,
}

impl Scope {
    pub fn find(&self, name: &str) -> Option<&ScopeColumn> {
        self.columns.iter().find(|c| c.name == name)
    }
}

pub(crate) struct Bound {
    /// Present only if there were no errors.
    pub plan: Option<Plan>,
    pub diagnostics: Vec<Diagnostic>,
    /// The scope before each operator, followed by the scope at the end.
    pub scopes: Vec<Scope>,
}

/// The error was already reported.
struct Reported;
type Bind<T> = Result<T, Reported>;

/// The tables that the policy allows, with hidden columns removed, for showing to the user.
pub(crate) fn visible_tables<'a>(schema: &'a Schema, policy: &'a AccessPolicy) -> impl Iterator<Item = &'a Table> {
    schema.tables.values().filter(|t| policy.rules.contains_key(&t.name))
}

/// Checks that every rule matches the schema, so that a typo cannot weaken the policy.
pub(crate) fn check_policy(schema: &Schema, policy: &AccessPolicy) -> Result<(), ConfigError> {
    for name in policy.rules.keys().chain(policy.hidden.keys()) {
        if !schema.tables.contains_key(name) {
            return Err(ConfigError(format!("The access policy names an unknown table '{name}'.")));
        }
    }
    for (name, columns) in &policy.hidden {
        if !policy.rules.contains_key(name) {
            return Err(ConfigError(format!(
                "The access policy hides columns of '{name}' but does not allow the table."
            )));
        }
        for column in columns {
            if !schema.tables[name].columns.iter().any(|c| c.name == *column) {
                return Err(ConfigError(format!("The access policy hides an unknown column '{column}' in '{name}'.")));
            }
        }
        if let Some(key) = schema.tables[name].key.as_ref().filter(|key| columns.contains(*key)) {
            return Err(ConfigError(format!("The access policy hides '{key}', which is the key of '{name}'.")));
        }
        if columns.len() == schema.tables[name].columns.len() {
            return Err(ConfigError(format!("The access policy hides every column of '{name}'.")));
        }
    }
    for (name, filter) in &policy.rules {
        if let Some(filter) = filter {
            let filter = policy_filter(filter, &schema.tables[name])?;
            if filter.cost > MAX_COST / 2 {
                return Err(ConfigError(format!("The row filter for '{name}' has too many values.")));
            }
        }
    }
    Ok(())
}

/// Scan columns are numbered in schema order, so a column's id is its position in the table.
/// The filter runs before any stored value is converted.
fn policy_filter(filter: &RowFilter, table: &Table) -> Result<Expr, ConfigError> {
    let column = |name: &String| {
        let position = table.columns.iter().position(|c| c.name == *name);
        let id = position
            .ok_or_else(|| ConfigError(format!("A row filter uses an unknown column '{name}' in '{}'.", table.name)))?;
        if table.columns[id].ty == ScalarType::Dynamic {
            return Err(ConfigError(format!(
                "A row filter cannot use the dynamic column '{name}' in '{}'.",
                table.name
            )));
        }
        Ok((Box::new(Expr::new(ExprKind::Column(id), scan_type(&table.columns[id]))), &table.columns[id]))
    };
    let literal = |value: &Value, column: &Column| {
        let (ty, name) = (column.ty, &column.name);
        let literal = match (value, ty) {
            (Value::Bool(v), ScalarType::Bool) if column.storage == Storage::Text => stored_bool(*v),
            (Value::Bool(v), ScalarType::Bool) => Literal::Bool(*v),
            (Value::Long(v), ScalarType::Long) => Literal::Long(*v),
            (Value::Real(v), ScalarType::Real) if v.is_finite() => Literal::Real(*v),
            (Value::String(v), ScalarType::String) if !v.contains('\0') => Literal::String(v.clone()),
            _ => {
                return Err(ConfigError(format!(
                    "The row filter value for '{name}' in '{}' is not a valid {ty}.",
                    table.name
                )))
            }
        };
        Ok(Expr::literal(literal))
    };
    let kind = match filter {
        RowFilter::Equals(name, value) => {
            let (left, column) = column(name)?;
            let right = Box::new(literal(value, column)?);
            ExprKind::Equal { left, right, negated: false }
        }
        RowFilter::In(name, values) => {
            let (item, column) = column(name)?;
            let list = values.iter().map(|v| literal(v, column)).collect::<Result<Vec<_>, _>>()?;
            if list.is_empty() {
                ExprKind::Or(Vec::new())
            } else {
                ExprKind::In { item, list, negated: false }
            }
        }
        RowFilter::All(filters) => {
            ExprKind::And(filters.iter().map(|f| policy_filter(f, table)).collect::<Result<_, _>>()?)
        }
    };
    Ok(Expr::new(kind, ScalarType::Bool))
}

/// The type that the scan reads, before any conversion.
fn scan_type(column: &Column) -> ScalarType {
    match column.storage {
        Storage::Native => column.ty,
        Storage::Integer(_) => ScalarType::Long,
        Storage::Text => ScalarType::String,
    }
}

/// The text of a Boolean in a column that has [`Storage::Text`].
fn stored_bool(value: bool) -> Literal {
    Literal::String(if value { "true" } else { "false" }.into())
}

/// `max_rows` is the application's limit on the result, applied after the whole query.
pub(crate) fn bind(
    query: &ast::Query,
    schema: &Schema,
    policy: &AccessPolicy,
    max_rows: Option<i64>,
) -> Result<Bound, ConfigError> {
    let mut binder = Binder {
        diagnostics: Vec::new(),
        scope: Scope { columns: Vec::new(), uncertain: true },
        column_costs: Vec::new(),
        overflowing: BTreeSet::new(),
        stored: BTreeMap::new(),
        key: None,
        steps: Vec::new(),
        total_cost: 0,
        op_span: Span::default(),
        aggregates: None,
    };
    let mut source = Vec::new();
    let mut scan = Vec::new();
    if let Some(name) = &query.table {
        let table = schema.tables.get(&name.name).filter(|_| policy.rules.contains_key(&name.name));
        if let Some(table) = table {
            source.clone_from(&table.source);
            let hidden = policy.hidden.get(&table.name);
            for (id, column) in table.columns.iter().enumerate() {
                scan.push(ScanColumn { id, source: column.source.clone(), ty: scan_type(column) });
                binder.column_costs.push(1);
            }
            binder.scope.uncertain = false;
            if let Some(filter) = &policy.rules[&table.name] {
                let filter = policy_filter(filter, table)?;
                let _ = binder.charge(name.span, &filter);
                binder.steps.push(Step::Filter(filter));
            }
            let mut converted = Vec::new();
            for (raw, column) in table.columns.iter().enumerate() {
                if hidden.is_some_and(|h| h.contains(&column.name)) {
                    continue;
                }
                let mut id = raw;
                let value = Box::new(Expr::new(ExprKind::Column(raw), scan_type(column)));
                let conversion = match column.storage {
                    Storage::Native => None,
                    Storage::Integer(unit) => Some(ExprKind::FromUnits { value, unit }),
                    Storage::Text => Some(ExprKind::FromText(value)),
                };
                if let Some(kind) = conversion {
                    id = binder.column_for(Expr::new(kind, column.ty), &mut converted);
                    binder.stored.insert(id, (raw, column.storage));
                }
                if table.key.as_ref() == Some(&column.name) {
                    binder.key = Some((id, column.ty));
                }
                binder.scope.columns.push(ScopeColumn {
                    name: column.name.clone(),
                    ty: column.ty,
                    id,
                    paths: column.paths.clone(),
                });
            }
            if !converted.is_empty() {
                binder.steps.push(Step::Compute(converted));
            }
        } else {
            // The same message covers a missing table and a forbidden one, so that the
            // error does not reveal which tables exist.
            let hint = catalog::did_you_mean(&name.name, visible_tables(schema, policy).map(|t| t.name.as_str()));
            let message = format!("The table '{}' does not exist, or you cannot access it.{hint}", name.name);
            binder.report(name.span, DiagnosticCode::UnknownTable, message);
        }
    }
    let mut scopes = vec![binder.scope.clone()];
    for op in &query.ops {
        binder.op_span = op.span;
        if binder.operator(&op.kind).is_err() {
            binder.aggregates = None;
            let keeps_columns = matches!(
                op.kind,
                OpKind::Where(_)
                    | OpKind::Sort(_)
                    | OpKind::Top { .. }
                    | OpKind::Take(_)
                    | OpKind::Error { changes_columns: false }
            );
            binder.scope.uncertain |= !keeps_columns;
        }
        scopes.push(binder.scope.clone());
        if binder.steps.len() > MAX_STEPS {
            binder.report(op.span, DiagnosticCode::LimitExceeded, "This query has too many operators.");
            break;
        }
    }
    scopes.resize(query.ops.len() + 1, binder.scope.clone());
    if let Some(rows) = max_rows {
        binder.steps.push(Step::Limit(rows));
    }
    let output =
        binder.scope.columns.iter().map(|c| OutputColumn { name: c.name.clone(), id: c.id, ty: c.ty }).collect();
    let key = binder.key.map(|(id, ty)| OutputColumn { name: key_name(&binder.scope), id, ty });
    let mut plan = Plan { source, scan, steps: binder.steps, output, key };
    plan.remove_unused_conversions();
    let complete = binder.diagnostics.is_empty() && !binder.scope.uncertain;
    Ok(Bound { plan: complete.then_some(plan), diagnostics: binder.diagnostics, scopes })
}

/// A name for the key that no visible column has. Some drivers return a row as a map from names to
/// values, and some ignore the case of names.
fn key_name(scope: &Scope) -> String {
    let mut name = String::from("kaycue_key");
    let mut number = 1;
    while scope.columns.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
        number += 1;
        name = format!("kaycue_key{number}");
    }
    name
}

struct Binder {
    diagnostics: Vec<Diagnostic>,
    scope: Scope,
    /// The cost of computing each column, indexed by id.
    column_costs: Vec<u64>,
    /// Columns whose [`Expr::may_overflow`] is true.
    overflowing: BTreeSet<ColumnId>,
    /// For each column that was converted from a stored integer or text, the column that still holds
    /// the stored value, and its form. Empty after an aggregation, which drops that column.
    stored: BTreeMap<ColumnId, (ColumnId, Storage)>,
    /// The table's key, until an aggregation drops it.
    key: Option<(ColumnId, ScalarType)>,
    steps: Vec<Step>,
    total_cost: u64,
    /// The operator that is being bound.
    op_span: Span,
    /// Present while binding `summarize` expressions, outside any aggregate call.
    aggregates: Option<Vec<(ColumnId, Aggregate)>>,
}

fn boxed(expr: Expr) -> Box<Expr> {
    Box::new(expr)
}

/// Converts a constant datetime or timespan to a whole number of units, to compare it with a
/// stored integer. Returns `None` if the database would have to compute a timespan.
fn bound(constant: &Expr, unit: TimeUnit, round_up: bool) -> Option<Expr> {
    match constant.kind {
        ExprKind::Literal(Literal::DateTime(v) | Literal::Timespan(v)) => {
            let rounds_up = round_up && v.rem_euclid(unit.micros()) != 0;
            Some(Expr::literal(Literal::Long(v.div_euclid(unit.micros()) + i64::from(rounds_up))))
        }
        _ if constant.ty == ScalarType::DateTime && constant.is_constant_time() => {
            let kind = ExprKind::ToUnits { value: boxed(constant.clone()), unit, round_up };
            Some(Expr::new(kind, ScalarType::Long))
        }
        _ => None,
    }
}

fn to_real(expr: Expr) -> Expr {
    match expr.kind {
        _ if expr.ty == ScalarType::Real => expr,
        // Rust's conversion rounds the same way on every platform.
        ExprKind::Literal(Literal::Long(v)) => Expr::literal(Literal::Real(v as f64)),
        _ => Expr::new(ExprKind::ToReal(boxed(expr)), ScalarType::Real),
    }
}

/// Makes the two sides the same type, converting `long` to `real` if they are mixed.
fn unify(left: Expr, right: Expr) -> (Expr, Expr) {
    if left.ty != right.ty && left.ty.is_numeric() && right.ty.is_numeric() {
        (to_real(left), to_real(right))
    } else {
        (left, right)
    }
}

/// Folds the case of `text` for comparison with `others`.
fn fold_case(text: Expr, others: &[&Expr]) -> Expr {
    if let ExprKind::Literal(Literal::String(s)) = &text.kind {
        return Expr::literal(Literal::String(s.to_ascii_lowercase()));
    }
    // Only letters that the other side contains can change the result.
    let mut letters = BTreeSet::new();
    for other in others {
        match &other.kind {
            ExprKind::Literal(Literal::String(s)) => {
                letters.extend(s.chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase()));
            }
            _ => letters.extend('A'..='Z'),
        }
    }
    if letters.is_empty() {
        return text;
    }
    Expr::new(ExprKind::FoldCase { text: boxed(text), letters: letters.into_iter().collect() }, ScalarType::String)
}

/// What is left of a declared path after `steps`, or `None` if it starts differently.
pub(crate) fn continue_path<'a>(declared: &'a [PathStep], steps: &[PathStep]) -> Option<&'a [PathStep]> {
    let (start, rest) = declared.split_at_checked(steps.len())?;
    let same = start.iter().zip(steps).all(|(a, b)| match (a, b) {
        (PathStep::Index(_), PathStep::Index(_)) => true,
        _ => a == b,
    });
    same.then_some(rest)
}

/// Whether text could be the written form of a JSON value that is not a string, or of a datetime,
/// timespan, or GUID.
fn looks_typed(text: &str) -> bool {
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace()).to_ascii_lowercase();
    let unsigned = text.trim_start_matches(['+', '-']);
    let number_or_date = unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && unsigned.chars().all(|c| c.is_ascii_digit() || "+-.:/, abcdefhmstxz".contains(c));
    let guid = text.len() >= 32 && text.chars().all(|c| c.is_ascii_hexdigit() || "-(){}".contains(c));
    let word = matches!(unsigned, "" | "true" | "false" | "null" | "nan" | "inf" | "infinity");
    number_or_date || guid || word || text.starts_with(['{', '[', '"'])
}

/// The function that converts a dynamic value for use with another type.
fn conversion_to(ty: ScalarType) -> &'static str {
    match ty {
        ScalarType::Bool => "tobool",
        ScalarType::Real => "toreal",
        ScalarType::Long => "tolong",
        _ => "tostring",
    }
}

/// The name that KQL gives to an expression without one, such as `a_b_0` for `a.b[0]`.
fn automatic_name(expr: &ast::Expr) -> Option<String> {
    match &expr.kind {
        ast::ExprKind::Name(name) => Some(name.clone()),
        ast::ExprKind::Path { base, steps } => {
            let mut name = automatic_name(base)?;
            for step in steps {
                name.push('_');
                match step {
                    PathStep::Key(key) => name.push_str(key),
                    PathStep::Index(index) if *index >= 0 => name.push_str(&index.to_string()),
                    PathStep::Index(_) => {}
                }
            }
            Some(name)
        }
        ast::ExprKind::Call { name, args }
            if matches!(name.name.as_str(), "bin" | "tostring" | "tolong" | "toreal" | "todouble" | "tobool") =>
        {
            automatic_name(args.first()?)
        }
        _ => None,
    }
}

impl Binder {
    fn report(&mut self, span: Span, code: DiagnosticCode, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(code, span, message));
    }

    fn fail<T>(&mut self, span: Span, code: DiagnosticCode, message: impl Into<String>) -> Bind<T> {
        self.report(span, code, message);
        Err(Reported)
    }

    fn mismatch<T>(&mut self, span: Span, message: impl Into<String>) -> Bind<T> {
        self.fail(span, DiagnosticCode::TypeMismatch, message)
    }

    /// Reports a dynamic value where only another type works.
    fn reject_dynamic(&mut self, expr: &Expr, span: Span, function: &str) -> Bind<()> {
        if expr.ty == ScalarType::Dynamic {
            return self.mismatch(span, format!("Convert this dynamic value with {function}() first."));
        }
        Ok(())
    }

    /// Prepares a dynamic value for a test of whether it equals `other`.
    ///
    /// Kusto's documentation shows this only for text and Booleans. All other types need an explicit
    /// conversion.
    fn scalar_for(&mut self, dynamic: Expr, span: Span, other: &Expr, other_span: Span) -> Bind<Expr> {
        if !other.is_literal() || !matches!(other.ty, ScalarType::String | ScalarType::Bool) {
            self.reject_dynamic(&dynamic, span, conversion_to(other.ty))?;
        }
        self.check_plain_text(other, other_span)?;
        Ok(Expr::new(ExprKind::Scalar(boxed(dynamic)), other.ty))
    }

    /// Kusto reads some JSON strings as numbers, dates, and other types. How it compares those with
    /// text is not documented, so such text needs an explicit conversion.
    fn check_plain_text(&mut self, literal: &Expr, span: Span) -> Bind<()> {
        match &literal.kind {
            ExprKind::Literal(Literal::String(text)) if looks_typed(text) => self.mismatch(
                span,
                "This text could also be null, a number, a date, or another JSON value. \
                 Convert the dynamic value with tostring() first.",
            ),
            _ => Ok(()),
        }
    }

    /// Databases compare JSON values differently, so they cannot be group keys.
    fn check_keys(&mut self, columns: &[ScopeColumn], span: Span) -> Bind<()> {
        match columns.iter().find(|c| c.ty == ScalarType::Dynamic) {
            Some(column) => {
                let message =
                    format!("Cannot group by the dynamic value '{}'. Convert it with tostring() first.", column.name);
                self.mismatch(span, message)
            }
            None => Ok(()),
        }
    }

    fn charge(&mut self, span: Span, expr: &Expr) -> Bind<()> {
        self.total_cost = self.total_cost.saturating_add(expr.cost);
        if self.total_cost > MAX_COST {
            return self.too_complex(span);
        }
        Ok(())
    }

    fn too_complex<T>(&mut self, span: Span) -> Bind<T> {
        self.fail(span, DiagnosticCode::LimitExceeded, "This query is too complex.")
    }

    fn new_column(&mut self, cost: u64) -> ColumnId {
        self.column_costs.push(cost);
        self.column_costs.len() - 1
    }

    /// Returns the column that holds an expression, adding it to `computed` if it is new.
    fn column_for(&mut self, expr: Expr, computed: &mut Vec<(ColumnId, Expr)>) -> ColumnId {
        if let ExprKind::Column(id) = expr.kind {
            return id;
        }
        let id = self.new_column(expr.cost);
        if expr.may_overflow {
            self.overflowing.insert(id);
        }
        computed.push((id, expr));
        id
    }

    fn operator(&mut self, op: &OpKind) -> Bind<()> {
        match op {
            OpKind::Error { .. } => return Err(Reported),
            OpKind::Where(predicate) => {
                let predicate = self.condition(predicate)?;
                self.steps.push(Step::Filter(predicate));
            }
            OpKind::Project(items) => {
                let columns = self.compute(items)?;
                self.scope.columns = columns;
            }
            OpKind::Extend(items) => {
                for new in self.compute(items)? {
                    match self.scope.columns.iter_mut().find(|c| c.name == new.name) {
                        Some(existing) => *existing = new,
                        None => self.scope.columns.push(new),
                    }
                }
            }
            OpKind::Summarize { aggregates, by } => self.summarize(aggregates, by)?,
            OpKind::Count => {
                let id = self.new_column(1);
                self.aggregate(Vec::new(), vec![(id, Aggregate::Count)]);
                self.scope.columns =
                    vec![ScopeColumn { name: "Count".into(), ty: ScalarType::Long, id, paths: Arc::from([]) }];
            }
            OpKind::Distinct(names) => {
                if let Some(names) = names {
                    let mut columns: Vec<ScopeColumn> = Vec::new();
                    for name in names {
                        let column = self.column(&name.name, name.span)?;
                        self.check_new_name(&column.name, name.span, &columns)?;
                        columns.push(column);
                    }
                    self.scope.columns = columns;
                }
                let columns = self.scope.columns.clone();
                self.check_keys(&columns, self.op_span)?;
                let keys = columns.iter().map(|c| c.id).collect();
                self.aggregate(keys, Vec::new());
            }
            OpKind::Sort(keys) => {
                let keys = keys.iter().map(|k| self.sort_key(k)).collect::<Bind<Vec<_>>>()?;
                self.steps.push(Step::Sort(keys));
            }
            OpKind::Top { count, key } => {
                let count = self.row_count(count)?;
                let key = self.sort_key(key)?;
                self.steps.push(Step::Sort(vec![key]));
                self.steps.push(Step::Limit(count));
            }
            OpKind::Take(count) => {
                let count = self.row_count(count)?;
                self.steps.push(Step::Limit(count));
            }
        }
        Ok(())
    }

    fn aggregate(&mut self, mut keys: Vec<ColumnId>, aggregates: Vec<(ColumnId, Aggregate)>) {
        keys.sort_unstable();
        keys.dedup();
        // Grouping computes each column once, so later uses are cheap.
        for key in &keys {
            self.column_costs[*key] = 1;
            self.overflowing.remove(key);
        }
        self.stored.clear();
        self.key = None;
        self.steps.push(Step::Aggregate { keys, aggregates });
    }

    fn condition(&mut self, expr: &ast::Expr) -> Bind<Expr> {
        let bound = self.expr(expr)?;
        self.reject_dynamic(&bound, expr.span, "tobool")?;
        if bound.ty != ScalarType::Bool {
            return self.mismatch(expr.span, format!("Expected a condition, but this is a {}.", bound.ty));
        }
        let bound = self.stored_condition(bound);
        self.charge(expr.span, &bound)?;
        Ok(bound)
    }

    /// Tests the stored text of a Boolean, so that the database can use an index. This gives false
    /// where the condition gives null, so it is only for places where the two mean the same.
    fn stored_condition(&self, expr: Expr) -> Expr {
        let test = |raw, value| {
            let right = boxed(Expr::literal(stored_bool(value)));
            Expr::new(ExprKind::Equal { left: boxed(raw), right, negated: false }, ScalarType::Bool)
        };
        if let Some(raw) = self.stored_text(&expr) {
            return test(raw, true);
        }
        let each = |items: Vec<Expr>| items.into_iter().map(|e| self.stored_condition(e)).collect();
        match expr.kind {
            ExprKind::And(items) => Expr::new(ExprKind::And(each(items)), ScalarType::Bool),
            ExprKind::Or(items) => Expr::new(ExprKind::Or(each(items)), ScalarType::Bool),
            ExprKind::Not(ref inner) => self.stored_text(inner).map_or(expr, |raw| test(raw, false)),
            _ => expr,
        }
    }

    /// Binds a whole expression and counts it toward the size limit.
    fn checked(&mut self, expr: &ast::Expr) -> Bind<Expr> {
        let bound = self.expr(expr)?;
        self.charge(expr.span, &bound)?;
        Ok(bound)
    }

    /// If the expression is a column that was converted from a stored integer, returns the column
    /// that holds the integer, and its unit.
    fn stored_side(&self, expr: &Expr) -> Option<(Expr, TimeUnit)> {
        let ExprKind::Column(id) = expr.kind else { return None };
        let (raw, Storage::Integer(unit)) = *self.stored.get(&id)? else { return None };
        Some((Expr::new(ExprKind::Column(raw), ScalarType::Long), unit))
    }

    /// If the expression is a Boolean that was converted from a stored text, returns the column that
    /// holds the text.
    fn stored_text(&self, expr: &Expr) -> Option<Expr> {
        let ExprKind::Column(id) = expr.kind else { return None };
        let (raw, Storage::Text) = *self.stored.get(&id)? else { return None };
        Some(Expr::new(ExprKind::Column(raw), ScalarType::String))
    }

    /// Compares the stored integer with a constant, so that the database can use an index.
    /// Returns `None` if this is not such a comparison.
    fn stored_compare(&self, op: CompareOp, left: &Expr, right: &Expr) -> Option<ExprKind> {
        let Some((raw, unit)) = self.stored_side(left) else {
            self.stored_side(right)?;
            let flipped = match op {
                CompareOp::Lt => CompareOp::Gt,
                CompareOp::Le => CompareOp::Ge,
                CompareOp::Gt => CompareOp::Lt,
                CompareOp::Ge => CompareOp::Le,
            };
            return self.stored_compare(flipped, right, left);
        };
        // `x > 1.5` means `x > 1` for a whole number, and `x >= 1.5` means `x >= 2`.
        let limit = bound(right, unit, matches!(op, CompareOp::Ge | CompareOp::Lt))?;
        Some(ExprKind::Compare { op, left: boxed(raw), right: boxed(limit) })
    }

    /// Like [`Self::stored_compare`], for equality with a Boolean, or with a literal that is a whole
    /// number of units.
    fn stored_equal(&self, left: &Expr, right: &Expr, negated: bool) -> Option<ExprKind> {
        let (column, literal) = if left.is_literal() { (right, left) } else { (left, right) };
        if let (Some(raw), ExprKind::Literal(Literal::Bool(value))) = (self.stored_text(column), &literal.kind) {
            let value = Expr::literal(stored_bool(*value));
            return Some(ExprKind::Equal { left: boxed(raw), right: boxed(value), negated });
        }
        let (raw, unit) = self.stored_side(column)?;
        match literal.kind {
            ExprKind::Literal(Literal::DateTime(v) | Literal::Timespan(v)) if v % unit.micros() == 0 => {
                let value = Expr::literal(Literal::Long(v / unit.micros()));
                Some(ExprKind::Equal { left: boxed(raw), right: boxed(value), negated })
            }
            _ => None,
        }
    }

    fn sort_key(&mut self, key: &ast::SortKey) -> Bind<SortKey> {
        let expr = self.checked(&key.expr)?;
        self.reject_dynamic(&expr, key.expr.span, "tostring")?;
        // The stored values have the same order, and the database can use an index for them.
        let raw = self.stored_side(&expr).map(|(raw, _)| raw).or_else(|| self.stored_text(&expr));
        let expr = raw.unwrap_or(expr);
        if expr.is_literal() {
            return self.fail(
                key.expr.span,
                DiagnosticCode::InvalidValue,
                "Sorting by a constant has no effect. Use a column.",
            );
        }
        Ok(SortKey { expr, descending: key.descending, nulls_first: key.nulls_first })
    }

    fn row_count(&mut self, expr: &ast::Expr) -> Bind<i64> {
        match expr.kind {
            ast::ExprKind::Literal(Literal::Long(v)) if v >= 0 => Ok(v),
            _ => self.fail(
                expr.span,
                DiagnosticCode::InvalidValue,
                "The number of rows must be a whole number, such as 10.",
            ),
        }
    }

    fn check_new_name(&mut self, name: &str, span: Span, columns: &[ScopeColumn]) -> Bind<()> {
        if let Err(message) = check_column_name(name) {
            return self.fail(span, DiagnosticCode::InvalidName, message);
        }
        if columns.iter().any(|c| c.name == name) {
            return self.fail(
                span,
                DiagnosticCode::InvalidName,
                format!("The column '{name}' is already defined here."),
            );
        }
        Ok(())
    }

    fn output_name(&mut self, item: &NamedExpr, taken: &[ScopeColumn]) -> Bind<String> {
        if let Some(name) = &item.name {
            self.check_new_name(&name.name, name.span, taken)?;
            return Ok(name.name.clone());
        }
        let span = item.expr.span;
        match &item.expr.kind {
            ast::ExprKind::Name(name) => {
                self.check_new_name(name, span, taken)?;
                return Ok(name.clone());
            }
            ast::ExprKind::Call { name, args } => {
                let first = args.first().and_then(automatic_name);
                if let Some(automatic) = automatic_name(&item.expr) {
                    self.check_new_name(&automatic, span, taken)?;
                    return Ok(automatic);
                }
                if self.aggregates.is_some() && catalog::find(catalog::AGGREGATES, &name.name).is_some() {
                    // KQL names these sum_x and count_, and numbers any duplicates.
                    let base = format!("{}_{}", name.name, first.unwrap_or_default());
                    let mut candidate = base.clone();
                    let mut number = 0;
                    while taken.iter().any(|c| c.name == candidate) {
                        number += 1;
                        candidate = format!("{base}{number}");
                    }
                    self.check_new_name(&candidate, span, taken)?;
                    return Ok(candidate);
                }
            }
            ast::ExprKind::Path { .. } => {
                if let Some(automatic) = automatic_name(&item.expr) {
                    self.check_new_name(&automatic, span, taken)?;
                    return Ok(automatic);
                }
            }
            _ => {}
        }
        self.fail(span, DiagnosticCode::InvalidName, "Give this expression a name, such as 'x = ...'.")
    }

    /// Binds the items of `project`, `extend`, or `by`, and adds a step for the computed ones.
    fn compute(&mut self, items: &[NamedExpr]) -> Bind<Vec<ScopeColumn>> {
        let mut columns = Vec::new();
        let mut computed = Vec::new();
        for item in items {
            let expr = self.checked(&item.expr)?;
            let name = self.output_name(item, &columns)?;
            let ty = expr.ty;
            let paths = self.known_paths(&expr);
            let id = self.column_for(expr, &mut computed);
            columns.push(ScopeColumn { name, ty, id, paths });
        }
        if !computed.is_empty() {
            self.steps.push(Step::Compute(computed));
        }
        Ok(columns)
    }

    fn summarize(&mut self, items: &[NamedExpr], by: &[NamedExpr]) -> Bind<()> {
        let mut columns = self.compute(by)?;
        self.check_keys(&columns, by.first().map_or(self.op_span, |first| first.expr.span))?;
        let keys = columns.iter().map(|c| c.id).collect();
        self.aggregates = Some(Vec::new());
        let mut computed = Vec::new();
        for item in items {
            let expr = self.checked(&item.expr)?;
            let name = self.output_name(item, &columns)?;
            let ty = expr.ty;
            let paths = self.known_paths(&expr);
            let id = self.column_for(expr, &mut computed);
            columns.push(ScopeColumn { name, ty, id, paths });
        }
        let aggregates = self.aggregates.take().unwrap_or_default();
        self.aggregate(keys, aggregates);
        if !computed.is_empty() {
            self.steps.push(Step::Compute(computed));
        }
        self.scope.columns = columns;
        Ok(())
    }

    /// The declared paths that continue from this expression.
    fn known_paths(&self, expr: &Expr) -> Arc<[KnownPath]> {
        let of_column = |id| self.scope.columns.iter().find(|c| c.id == id).map(|c| c.paths.clone());
        match &expr.kind {
            ExprKind::Column(id) => of_column(*id).unwrap_or_default(),
            ExprKind::Path { base, steps } => {
                let paths = self.known_paths(base);
                let inner = paths.iter().filter_map(|p| {
                    let rest = continue_path(&p.steps, steps).filter(|rest| !rest.is_empty())?;
                    Some(KnownPath { steps: rest.to_vec(), ty: p.ty })
                });
                inner.collect()
            }
            _ => Arc::from([]),
        }
    }

    fn column(&mut self, name: &str, span: Span) -> Bind<ScopeColumn> {
        if let Some(column) = self.scope.find(name) {
            return Ok(column.clone());
        }
        if self.scope.uncertain {
            return Err(Reported);
        }
        let hint = catalog::did_you_mean(name, self.scope.columns.iter().map(|c| c.name.as_str()));
        self.fail(span, DiagnosticCode::UnknownColumn, format!("There is no column named '{name}' here.{hint}"))
    }

    fn expr(&mut self, expr: &ast::Expr) -> Bind<Expr> {
        let bound = self.expr_unchecked(expr)?;
        // Checking at every level also bounds the work of copying an operand.
        if bound.cost > MAX_COST {
            return self.too_complex(expr.span);
        }
        Ok(bound)
    }

    fn text(&mut self, expr: &ast::Expr) -> Bind<Expr> {
        let bound = self.expr(expr)?;
        self.reject_dynamic(&bound, expr.span, "tostring")?;
        if bound.ty != ScalarType::String {
            return self.mismatch(expr.span, format!("Expected a string, but this is a {}.", bound.ty));
        }
        Ok(bound)
    }

    fn expr_unchecked(&mut self, expr: &ast::Expr) -> Bind<Expr> {
        use ScalarType::{Bool, DateTime, Dynamic, Long, Real, String as Text, Timespan};
        let span = expr.span;
        let (kind, ty) = match &expr.kind {
            ast::ExprKind::Name(name) => {
                let column = self.column(name, span)?;
                if self.aggregates.is_some() {
                    let message = format!("Use '{name}' inside an aggregate such as max(), or add it after 'by'.");
                    return self.fail(span, DiagnosticCode::TypeMismatch, message);
                }
                let cost = self.column_costs[column.id];
                let may_overflow = self.overflowing.contains(&column.id);
                return Ok(Expr { kind: ExprKind::Column(column.id), ty: column.ty, cost, may_overflow });
            }
            ast::ExprKind::Literal(literal) => return Ok(Expr::literal(literal.clone())),
            ast::ExprKind::Path { base, steps } => {
                let base_expr = self.expr(base)?;
                if base_expr.ty != Dynamic {
                    let message = format!("Only a dynamic value has parts, but this is a {}.", base_expr.ty);
                    return self.mismatch(base.span, message);
                }
                (ExprKind::Path { base: boxed(base_expr), steps: steps.clone() }, Dynamic)
            }
            ast::ExprKind::And(items) | ast::ExprKind::Or(items) => {
                let mut bound = Vec::new();
                for item in items {
                    let e = self.expr(item)?;
                    self.reject_dynamic(&e, item.span, "tobool")?;
                    if e.ty != Bool {
                        return self.mismatch(item.span, format!("Expected a condition, but this is a {}.", e.ty));
                    }
                    bound.push(e);
                }
                let is_and = matches!(expr.kind, ast::ExprKind::And(_));
                (if is_and { ExprKind::And(bound) } else { ExprKind::Or(bound) }, Bool)
            }
            ast::ExprKind::Negate(operand) => {
                let e = self.expr(operand)?;
                self.reject_dynamic(&e, operand.span, "tolong")?;
                if !matches!(e.ty, Long | Real | Timespan) {
                    return self.mismatch(span, format!("'-' does not work on a {}.", e.ty));
                }
                let ty = e.ty;
                (ExprKind::Negate(boxed(e)), ty)
            }
            ast::ExprKind::Binary { op, left, right } => {
                let (mut l, mut r) = (self.expr(left)?, self.expr(right)?);
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne | BinaryOp::EqIgnoreCase | BinaryOp::NeIgnoreCase) {
                    if l.ty == Dynamic {
                        l = self.scalar_for(l, left.span, &r, right.span)?;
                    } else if r.ty == Dynamic {
                        r = self.scalar_for(r, right.span, &l, left.span)?;
                    }
                }
                self.reject_dynamic(&l, left.span, conversion_to(r.ty))?;
                self.reject_dynamic(&r, right.span, conversion_to(l.ty))?;
                return self.binary(*op, l, r, span);
            }
            ast::ExprKind::Text { op, ignore_case, negated, left, right } => {
                let mut l = self.expr(left)?;
                if l.ty == Dynamic {
                    l = Expr::new(ExprKind::Convert(boxed(l)), Text);
                }
                if l.ty != Text {
                    return self.mismatch(left.span, format!("Expected a string, but this is a {}.", l.ty));
                }
                let mut r = self.text(right)?;
                if *ignore_case {
                    (l, r) = (fold_case(l.clone(), &[&r]), fold_case(r, &[&l]));
                }
                let found = ExprKind::Text { op: *op as TextOp, left: boxed(l), right: boxed(r) };
                if !negated {
                    (found, Bool)
                } else {
                    (ExprKind::Not(boxed(Expr::new(found, Bool))), Bool)
                }
            }
            ast::ExprKind::In { ignore_case, negated, item, list } => {
                let mut item_expr = self.expr(item)?;
                let mut bound = Vec::new();
                for value in list {
                    let e = self.expr(value)?;
                    if item_expr.ty == Dynamic && e.is_literal() && e.ty == Text {
                        item_expr = self.scalar_for(item_expr, item.span, &e, value.span)?;
                    } else if matches!(&item_expr.kind, ExprKind::Scalar(_)) {
                        self.check_plain_text(&e, value.span)?;
                    }
                    if !e.is_literal() {
                        return self.fail(
                            value.span,
                            DiagnosticCode::Unsupported,
                            "The list can contain only literal values.",
                        );
                    }
                    self.reject_dynamic(&item_expr, item.span, conversion_to(e.ty))?;
                    if e.ty != item_expr.ty && !(e.ty.is_numeric() && item_expr.ty.is_numeric()) {
                        let message = format!("This is a {}, but the left side is a {}.", e.ty, item_expr.ty);
                        return self.mismatch(value.span, message);
                    }
                    bound.push(e);
                }
                self.reject_dynamic(&item_expr, item.span, "tostring")?;
                if item_expr.ty != Text && *ignore_case {
                    return self.mismatch(item.span, format!("Expected a string, but this is a {}.", item_expr.ty));
                }
                if *ignore_case {
                    item_expr = fold_case(item_expr, &bound.iter().collect::<Vec<_>>());
                    bound = bound.into_iter().map(|e| fold_case(e, &[])).collect();
                }
                if item_expr.ty == Real || bound.iter().any(|e| e.ty == Real) {
                    item_expr = to_real(item_expr);
                    bound = bound.into_iter().map(to_real).collect();
                }
                (ExprKind::In { item: boxed(item_expr), list: bound, negated: *negated }, Bool)
            }
            ast::ExprKind::Between { negated, item, low, high } => {
                let (mut i, mut l, mut h) = (self.expr(item)?, self.expr(low)?, self.expr(high)?);
                self.reject_dynamic(&i, item.span, conversion_to(l.ty))?;
                self.reject_dynamic(&l, low.span, conversion_to(i.ty))?;
                self.reject_dynamic(&h, high.span, conversion_to(i.ty))?;
                if i.ty == DateTime && l.ty == DateTime && h.ty == Timespan {
                    // `start .. 1h` means the hour after `start`.
                    h = Expr::new(ExprKind::AddTime { time: boxed(l.clone()), span: boxed(h) }, DateTime);
                }
                if [i.ty, l.ty, h.ty].iter().all(|t| t.is_numeric()) && [i.ty, l.ty, h.ty].contains(&Real) {
                    (i, l, h) = (to_real(i), to_real(l), to_real(h));
                }
                if !matches!(i.ty, Long | Real | DateTime | Timespan) || i.ty != l.ty || i.ty != h.ty {
                    let message =
                        format!("'between' cannot compare a {} with a range from {} to {}.", i.ty, l.ty, h.ty);
                    return self.mismatch(span, message);
                }
                let stored = self
                    .stored_side(&i)
                    .and_then(|(raw, unit)| Some((raw, bound(&l, unit, true)?, bound(&h, unit, false)?)));
                let (i, l, h) = stored.unwrap_or((i, l, h));
                let inside = ExprKind::Between { item: boxed(i), low: boxed(l), high: boxed(h) };
                if !negated {
                    (inside, Bool)
                } else {
                    (ExprKind::Not(boxed(Expr::new(inside, Bool))), Bool)
                }
            }
            ast::ExprKind::Call { name, args } => return self.call(name, args, span),
        };
        Ok(Expr::new(kind, ty))
    }

    fn binary(&mut self, op: BinaryOp, left: Expr, right: Expr, span: Span) -> Bind<Expr> {
        use BinaryOp as B;
        use ScalarType::{Bool, DateTime, Long, Real, String as Text, Timespan};
        let types = (left.ty, right.ty);
        let (left, right) = unify(left, right);
        let same = left.ty == right.ty;
        let compare = match op {
            B::Lt => Some(CompareOp::Lt),
            B::Le => Some(CompareOp::Le),
            B::Gt => Some(CompareOp::Gt),
            B::Ge => Some(CompareOp::Ge),
            _ => None,
        };
        let arith = match op {
            B::Add => Some((ArithOp::Add, "+")),
            B::Sub => Some((ArithOp::Sub, "-")),
            B::Mul => Some((ArithOp::Mul, "*")),
            B::Div => Some((ArithOp::Div, "/")),
            B::Mod => Some((ArithOp::Mod, "%")),
            _ => None,
        };
        if let Some(op) = compare {
            if !same || !matches!(left.ty, Long | Real | DateTime | Timespan) {
                return self.mismatch(span, format!("Cannot compare the order of a {} and a {}.", types.0, types.1));
            }
            let stored = self.stored_compare(op, &left, &right);
            let kind = stored.unwrap_or_else(|| ExprKind::Compare { op, left: boxed(left), right: boxed(right) });
            return Ok(Expr::new(kind, Bool));
        }
        let Some((op, symbol)) = arith else {
            let ignore_case = matches!(op, B::EqIgnoreCase | B::NeIgnoreCase);
            if !same || (ignore_case && left.ty != Text) {
                let message = format!("Cannot test whether a {} equals a {} here.", types.0, types.1);
                return self.mismatch(span, message);
            }
            let (left, right) = if ignore_case {
                (fold_case(left.clone(), &[&right]), fold_case(right, &[&left]))
            } else {
                (left, right)
            };
            let negated = matches!(op, B::Ne | B::NeIgnoreCase);
            let stored = self.stored_equal(&left, &right, negated);
            let kind = stored.unwrap_or_else(|| ExprKind::Equal { left: boxed(left), right: boxed(right), negated });
            return Ok(Expr::new(kind, Bool));
        };
        let ty = left.ty;
        let kind = match (op, left.ty, right.ty) {
            (ArithOp::Mod, Long, Long) => ExprKind::Arith { op, left: boxed(left), right: boxed(right) },
            (ArithOp::Mod, Real, Real) => {
                return self.fail(
                    span,
                    DiagnosticCode::Unsupported,
                    "'%' works only on whole numbers, because Postgres has no real remainder.",
                );
            }
            (_, Long, Long) | (_, Real, Real) => ExprKind::Arith { op, left: boxed(left), right: boxed(right) },
            (ArithOp::Add | ArithOp::Sub, Timespan, Timespan) => {
                ExprKind::Arith { op, left: boxed(left), right: boxed(right) }
            }
            (ArithOp::Add, DateTime, Timespan) => ExprKind::AddTime { time: boxed(left), span: boxed(right) },
            (ArithOp::Sub, DateTime, Timespan) => {
                let negative = Expr::new(ExprKind::Negate(boxed(right)), Timespan);
                ExprKind::AddTime { time: boxed(left), span: boxed(negative) }
            }
            (ArithOp::Sub, DateTime, DateTime) => {
                let kind = ExprKind::TimeBetween { left: boxed(left), right: boxed(right) };
                return Ok(Expr::new(kind, Timespan));
            }
            _ => return self.mismatch(span, format!("'{symbol}' does not work on a {} and a {}.", types.0, types.1)),
        };
        Ok(Expr::new(kind, ty))
    }

    fn arguments<const N: usize>(&mut self, name: &ast::Ident, args: &[ast::Expr], span: Span) -> Bind<[Expr; N]> {
        let bound = args.iter().map(|a| self.expr(a)).collect::<Bind<Vec<_>>>()?;
        let count = bound.len();
        match bound.try_into() {
            Ok(array) => Ok(array),
            Err(_) => {
                let plural = if N == 1 { "" } else { "s" };
                self.fail(
                    span,
                    DiagnosticCode::Syntax,
                    format!("{}() takes {N} argument{plural}, but got {count}.", name.name),
                )
            }
        }
    }

    fn call(&mut self, name: &ast::Ident, args: &[ast::Expr], span: Span) -> Bind<Expr> {
        use ScalarType::{Bool, DateTime, Dynamic, Long, Real, String as Text, Timespan};
        if catalog::find(catalog::AGGREGATES, &name.name).is_some() {
            let Some(outer) = self.aggregates.take() else {
                let message = format!("{}() is an aggregate. Use it directly inside 'summarize'.", name.name);
                return self.fail(name.span, DiagnosticCode::TypeMismatch, message);
            };
            let (aggregate, ty) = self.aggregate_call(name, args, span)?;
            let id = self.new_column(1);
            let may_overflow = matches!(&aggregate, Aggregate::Sum(e) | Aggregate::AvgTimespan(e) if e.may_overflow);
            if may_overflow {
                self.overflowing.insert(id);
            }
            let mut outer = outer;
            outer.push((id, aggregate));
            self.aggregates = Some(outer);
            return Ok(Expr { may_overflow, ..Expr::new(ExprKind::Column(id), ty) });
        }
        let (kind, ty) = match name.name.as_str() {
            "now" => {
                let [] = self.arguments(name, args, span)?;
                (ExprKind::Now, DateTime)
            }
            "ago" => {
                let [age] = self.arguments(name, args, span)?;
                if age.ty != Timespan {
                    return self
                        .mismatch(span, format!("ago() needs a timespan such as 1h, but this is a {}.", age.ty));
                }
                let negative = Expr::new(ExprKind::Negate(boxed(age)), Timespan);
                let now = Expr::new(ExprKind::Now, DateTime);
                (ExprKind::AddTime { time: boxed(now), span: boxed(negative) }, DateTime)
            }
            "bin" => {
                let [value, size] = self.arguments(name, args, span)?;
                self.reject_dynamic(&value, args[0].span, conversion_to(size.ty))?;
                let positive = match size.kind {
                    ExprKind::Literal(Literal::Long(v) | Literal::Timespan(v)) => v > 0,
                    ExprKind::Literal(Literal::Real(v)) => v > 0.0,
                    _ => false,
                };
                let (value, size) = unify(value, size);
                if !matches!((value.ty, size.ty), (Long, Long) | (Real, Real) | (DateTime, Timespan)) {
                    return self
                        .mismatch(span, format!("bin() does not work on a {} with a {} size.", value.ty, size.ty));
                }
                if !positive {
                    return self.fail(
                        args[1].span,
                        DiagnosticCode::InvalidValue,
                        "The bin size must be a positive literal, such as 10 or 1h.",
                    );
                }
                let ty = value.ty;
                (ExprKind::Bin { value: boxed(value), size: boxed(size) }, ty)
            }
            "not" => {
                let [e] = self.arguments(name, args, span)?;
                self.reject_dynamic(&e, args[0].span, "tobool")?;
                if e.ty != Bool {
                    return self.mismatch(span, format!("not() needs a condition, but this is a {}.", e.ty));
                }
                (ExprKind::Not(boxed(e)), Bool)
            }
            "isnull" | "isnotnull" | "isempty" | "isnotempty" => {
                let [e] = self.arguments(name, args, span)?;
                let test = if name.name.ends_with("empty") && matches!(e.ty, Text | Dynamic) {
                    ExprKind::IsEmpty(boxed(e))
                } else {
                    ExprKind::IsNull(boxed(e))
                };
                if name.name.starts_with("isnot") {
                    (ExprKind::Not(boxed(Expr::new(test, Bool))), Bool)
                } else {
                    (test, Bool)
                }
            }
            "iff" | "iif" => {
                let [condition, then, otherwise] = self.arguments(name, args, span)?;
                self.reject_dynamic(&condition, args[0].span, "tobool")?;
                if condition.ty != Bool {
                    return self
                        .mismatch(args[0].span, format!("Expected a condition, but this is a {}.", condition.ty));
                }
                let (then, otherwise) = unify(then, otherwise);
                if then.ty != otherwise.ty {
                    self.reject_dynamic(&then, args[1].span, conversion_to(otherwise.ty))?;
                    self.reject_dynamic(&otherwise, args[2].span, conversion_to(then.ty))?;
                }
                if then.ty != otherwise.ty {
                    let message = format!(
                        "Both results must have the same type, but these are {} and {}.",
                        then.ty, otherwise.ty
                    );
                    return self.mismatch(span, message);
                }
                let ty = then.ty;
                (ExprKind::If { condition: boxed(condition), then: boxed(then), otherwise: boxed(otherwise) }, ty)
            }
            "coalesce" | "strcat" => {
                let is_strcat = name.name == "strcat";
                let mut items = args.iter().map(|a| self.expr(a)).collect::<Bind<Vec<_>>>()?;
                if items.len() < if is_strcat { 1 } else { 2 } {
                    return self.fail(span, DiagnosticCode::Syntax, format!("{}() needs more arguments.", name.name));
                }
                if items.iter().all(|e| e.ty.is_numeric()) && items.iter().any(|e| e.ty == Real) {
                    items = items.into_iter().map(to_real).collect();
                }
                let ty = if is_strcat { Text } else { items[0].ty };
                if is_strcat || items.iter().any(|e| e.ty != Dynamic) {
                    let other = items.iter().map(|e| e.ty).find(|t| *t != Dynamic).unwrap_or(Text);
                    let function = conversion_to(if is_strcat { Text } else { other });
                    for (e, arg) in items.iter().zip(args) {
                        self.reject_dynamic(e, arg.span, function)?;
                    }
                }
                if let Some(i) = items.iter().position(|e| e.ty != ty) {
                    let message = format!("Expected a {ty}, but this is a {}.", items[i].ty);
                    return self.mismatch(args[i].span, message);
                }
                (if is_strcat { ExprKind::Concat(items) } else { ExprKind::Coalesce(items) }, ty)
            }
            "strlen" => {
                let [e] = self.arguments(name, args, span)?;
                self.reject_dynamic(&e, args[0].span, "tostring")?;
                if e.ty != Text {
                    return self.mismatch(span, format!("strlen() needs a string, but this is a {}.", e.ty));
                }
                (ExprKind::TextLength(boxed(e)), Long)
            }
            "tostring" | "tolong" | "toreal" | "todouble" | "tobool" => {
                let [e] = self.arguments(name, args, span)?;
                let target = match name.name.as_str() {
                    "tostring" => Text,
                    "tolong" => Long,
                    "tobool" => Bool,
                    _ => Real,
                };
                if e.ty == target {
                    return Ok(e);
                }
                if (e.ty, target) == (Long, Real) {
                    return Ok(to_real(e));
                }
                if e.ty != Dynamic {
                    let message = format!("{}() converts only dynamic values, but this is a {}.", name.name, e.ty);
                    return self.fail(args[0].span, DiagnosticCode::Unsupported, message);
                }
                (ExprKind::Convert(boxed(e)), target)
            }
            other => {
                if let Some(reason) = catalog::unsupported_function(other) {
                    let message = format!("The function '{other}' is not supported.{reason}");
                    return self.fail(name.span, DiagnosticCode::Unsupported, message);
                }
                let known = catalog::FUNCTIONS.iter().chain(catalog::AGGREGATES).map(|f| f.name);
                let hint = catalog::did_you_mean(other, known);
                return self.fail(
                    name.span,
                    DiagnosticCode::UnknownFunction,
                    format!("Unknown function '{other}'.{hint}"),
                );
            }
        };
        Ok(Expr::new(kind, ty))
    }

    fn aggregate_call(&mut self, name: &ast::Ident, args: &[ast::Expr], span: Span) -> Bind<(Aggregate, ScalarType)> {
        use ScalarType::{Bool, DateTime, Long, Real, Timespan};
        if name.name == "count" {
            let [] = self.arguments(name, args, span)?;
            return Ok((Aggregate::Count, Long));
        }
        let [arg] = self.arguments(name, args, span)?;
        self.charge(span, &arg)?;
        let ty = arg.ty;
        let conversion = match name.name.as_str() {
            "countif" => "tobool",
            "dcount" => "tostring",
            _ => "tolong",
        };
        self.reject_dynamic(&arg, args[0].span, conversion)?;
        let accepted: &[ScalarType] = match name.name.as_str() {
            "countif" => &[Bool],
            "sum" | "avg" => &[Long, Real, Timespan],
            "min" | "max" => &[Long, Real, DateTime, Timespan],
            _ => &[ty],
        };
        if !accepted.contains(&ty) {
            return self.mismatch(span, format!("{}() does not work on a {ty}.", name.name));
        }
        Ok(match name.name.as_str() {
            "countif" => (Aggregate::CountIf(arg), Long),
            "sum" => (Aggregate::Sum(arg), ty),
            "avg" if ty == Timespan => (Aggregate::AvgTimespan(arg), ty),
            "avg" => (Aggregate::Avg(to_real(arg)), Real),
            "min" => (Aggregate::Min(arg), ty),
            "max" => (Aggregate::Max(arg), ty),
            _ => (Aggregate::CountDistinct(arg), Long),
        })
    }
}
