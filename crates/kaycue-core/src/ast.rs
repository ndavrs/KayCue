//! The syntax tree. It records what the user wrote and knows nothing about the schema.

use crate::diagnostic::Span;

#[derive(Debug, Clone)]
pub(crate) struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug)]
pub(crate) struct Query {
    pub table: Option<Ident>,
    pub ops: Vec<Op>,
}

#[derive(Debug)]
pub(crate) struct Op {
    pub kind: OpKind,
    pub span: Span,
}

#[derive(Debug)]
pub(crate) enum OpKind {
    Where(Expr),
    Project(Vec<NamedExpr>),
    Extend(Vec<NamedExpr>),
    Summarize {
        aggregates: Vec<NamedExpr>,
        by: Vec<NamedExpr>,
    },
    Sort(Vec<SortKey>),
    Top {
        count: Expr,
        key: SortKey,
    },
    Take(Expr),
    Count,
    /// `None` means `distinct *`.
    Distinct(Option<Vec<Ident>>),
    /// The operator had a syntax error, which was already reported.
    Error {
        changes_columns: bool,
    },
}

impl OpKind {
    /// Whether an operator with this keyword only filters or orders rows.
    pub fn keeps_columns(keyword: &str) -> bool {
        matches!(keyword, "where" | "filter" | "sort" | "order" | "top" | "take" | "limit")
    }
}

#[derive(Debug)]
pub(crate) struct NamedExpr {
    pub name: Option<Ident>,
    pub expr: Expr,
}

#[derive(Debug)]
pub(crate) struct SortKey {
    pub expr: Expr,
    pub descending: bool,
    pub nulls_first: bool,
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    /// Height of this tree, which the parser limits so that recursion is always safe.
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Literal {
    Bool(bool),
    Long(i64),
    Real(f64),
    String(String),
    DateTime(i64),
    Timespan(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Eq,
    Ne,
    EqIgnoreCase,
    NeIgnoreCase,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextOp {
    Contains,
    StartsWith,
    EndsWith,
}

/// One step from a JSON value to a value inside it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PathStep {
    Key(String),
    /// Counts from the end of the array if it is negative: -1 is the last element.
    Index(i64),
}

#[derive(Debug)]
pub(crate) enum ExprKind {
    Name(String),
    /// The base is always a name.
    Path {
        base: Box<Expr>,
        steps: Vec<PathStep>,
    },
    Literal(Literal),
    Negate(Box<Expr>),
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `and` and `or` are flat, so that a long chain does not make a deep tree.
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Text {
        op: TextOp,
        ignore_case: bool,
        negated: bool,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    In {
        ignore_case: bool,
        negated: bool,
        item: Box<Expr>,
        list: Vec<Expr>,
    },
    Between {
        negated: bool,
        item: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
    },
    Call {
        name: Ident,
        args: Vec<Expr>,
    },
}
