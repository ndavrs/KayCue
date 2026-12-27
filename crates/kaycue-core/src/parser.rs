//! A recursive-descent parser. After a syntax error it continues at the next `|`,
//! so one mistake does not hide problems in the rest of the query.

use crate::ast::*;
use crate::catalog;
use crate::diagnostic::{Diagnostic, DiagnosticCode, Span};
use crate::lexer::{lex, Tok, Token};

/// Small enough for the smallest thread stacks that applications commonly use.
const MAX_EXPR_DEPTH: usize = 32;

const MAX_PATH_STEPS: usize = 16;
const MAX_KEY_BYTES: usize = 256;

/// The error was already reported.
struct Reported;
type Parse<T> = Result<T, Reported>;

pub(crate) fn parse(text: &str) -> (Query, Vec<Diagnostic>) {
    let lexed = lex(text);
    let mut parser = Parser { tokens: lexed.tokens, pos: 0, end: text.len(), depth: 0, diagnostics: lexed.diagnostics };
    let query = parser.query();
    parser.diagnostics.sort_by_key(|d| d.span.start);
    (query, parser.diagnostics)
}

/// Reads a path without the name before it, such as `a['b'][0].c`.
pub(crate) fn parse_path(text: &str) -> Result<Vec<PathStep>, String> {
    let dot = if text.starts_with(['[', '.']) { "" } else { "." };
    let lexed = lex(&format!("x{dot}{text}"));
    let mut parser = Parser { tokens: lexed.tokens, pos: 0, end: 0, depth: 0, diagnostics: lexed.diagnostics };
    let expr = parser.primary();
    if parser.peek().is_some() {
        let _ = parser.expected::<()>("'.' or '['");
    }
    if let Some(error) = parser.diagnostics.first() {
        return Err(error.message.clone());
    }
    match expr.map(|e| e.kind) {
        Ok(ExprKind::Path { steps, .. }) => Ok(steps),
        _ => Err("Expected a path, such as a.b or ['a b'][0].".into()),
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    end: usize,
    depth: usize,
    diagnostics: Vec<Diagnostic>,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn at(&self, punct: &str) -> bool {
        self.peek().is_some_and(|t| t.is(punct))
    }

    fn at_keyword(&self, word: &str) -> bool {
        self.peek().and_then(Token::keyword) == Some(word)
    }

    fn eat(&mut self, punct: &str) -> bool {
        let found = self.at(punct);
        self.pos += usize::from(found);
        found
    }

    fn eat_keyword(&mut self, word: &str) -> bool {
        let found = self.at_keyword(word);
        self.pos += usize::from(found);
        found
    }

    /// The span of the next token, or an empty span at the end of the text.
    fn here(&self) -> Span {
        self.peek().map_or(Span::new(self.end, self.end), |t| t.span)
    }

    fn previous(&self) -> Span {
        self.pos.checked_sub(1).map_or(Span::default(), |i| self.tokens[i].span)
    }

    fn fail<T>(&mut self, span: Span, code: DiagnosticCode, message: impl Into<String>) -> Parse<T> {
        self.diagnostics.push(Diagnostic::new(code, span, message));
        Err(Reported)
    }

    fn expected<T>(&mut self, what: &str) -> Parse<T> {
        match self.peek().map(|t| &t.tok) {
            // The lexer already reported this token.
            Some(Tok::Error) => Err(Reported),
            _ => self.fail(self.here(), DiagnosticCode::Syntax, format!("Expected {what}.")),
        }
    }

    fn expect(&mut self, punct: &str) -> Parse<()> {
        if self.eat(punct) {
            Ok(())
        } else {
            self.expected(&format!("'{punct}'"))
        }
    }

    fn query(&mut self) -> Query {
        let mut table = None;
        if self.at_keyword("let") {
            let _ = self.fail::<()>(self.here(), DiagnosticCode::Unsupported, "'let' statements are not supported.");
            return Query { table, ops: Vec::new() };
        }
        // `range` starts a statement only before a name, because Kusto also accepts it as a table name.
        let is_range = self.at_keyword("range")
            && self.tokens.get(self.pos + 1).is_some_and(|t| matches!(t.tok, Tok::Ident { .. }));
        let first = self.peek().and_then(Token::keyword).map(str::to_owned);
        if let Some(word) = first.filter(|word| is_range || catalog::is_statement(word)) {
            let message =
                format!("'{word}' statements are not supported. If this is the name of a table, write ['{word}'].");
            let _ = self.fail::<()>(self.here(), DiagnosticCode::Unsupported, message);
            return Query { table, ops: Vec::new() };
        }
        if let Ok(name) = self.ident("a table name") {
            table = Some(name);
            if self.peek().is_some() && !self.at("|") && !self.at(";") {
                let _ = self.expected::<()>("'|' after the table name");
            }
        }
        self.skip_to_pipe();
        let mut ops = Vec::new();
        while self.eat("|") {
            let start = self.here();
            let changes_columns = !self.peek().and_then(Token::keyword).is_some_and(OpKind::keeps_columns);
            let kind = self.operator().and_then(|kind| {
                if self.peek().is_none() || self.at("|") || self.at(";") {
                    Ok(kind)
                } else {
                    self.expected("'|' or the end of the query")
                }
            });
            if kind.is_err() {
                self.skip_to_pipe();
            }
            ops.push(Op { span: start.to(self.previous()), kind: kind.unwrap_or(OpKind::Error { changes_columns }) });
        }
        if self.eat(";") && self.peek().is_some() {
            let _ = self.fail::<()>(self.here(), DiagnosticCode::Unsupported, "Only one query statement is supported.");
        }
        Query { table, ops }
    }

    fn skip_to_pipe(&mut self) {
        while self.peek().is_some() && !self.at("|") && !self.at(";") {
            self.pos += 1;
        }
    }

    fn ident(&mut self, what: &str) -> Parse<Ident> {
        if let Some(Token { tok: Tok::Ident { name, .. }, span }) = self.peek() {
            let ident = Ident { name: name.clone(), span: *span };
            self.pos += 1;
            return Ok(ident);
        }
        self.expected(what)
    }

    fn operator(&mut self) -> Parse<OpKind> {
        let word = self.ident("an operator such as 'where'")?;
        Ok(match word.name.as_str() {
            "where" | "filter" => OpKind::Where(self.expr()?),
            "project" => OpKind::Project(self.list(Self::named_expr)?),
            "extend" => OpKind::Extend(self.list(Self::named_expr)?),
            "summarize" => {
                let aggregates = if self.at_keyword("by") { Vec::new() } else { self.list(Self::named_expr)? };
                let by = if self.eat_keyword("by") { self.list(Self::named_expr)? } else { Vec::new() };
                OpKind::Summarize { aggregates, by }
            }
            "sort" | "order" => {
                if !self.eat_keyword("by") {
                    return self.expected("'by'");
                }
                OpKind::Sort(self.list(Self::sort_key)?)
            }
            "top" => {
                let count = self.expr()?;
                if !self.eat_keyword("by") {
                    return self.expected("'by'");
                }
                OpKind::Top { count, key: self.sort_key()? }
            }
            "take" | "limit" => OpKind::Take(self.expr()?),
            "count" => OpKind::Count,
            "distinct" if self.eat("*") => OpKind::Distinct(None),
            "distinct" => OpKind::Distinct(Some(self.list(|p| p.ident("a column name"))?)),
            name if catalog::UNSUPPORTED_OPERATORS.contains(&name) => {
                return self.fail(
                    word.span,
                    DiagnosticCode::Unsupported,
                    format!("The '{name}' operator is not supported."),
                );
            }
            name => {
                let hint = catalog::did_you_mean(name, catalog::OPERATORS.iter().map(|o| o.name));
                return self.fail(
                    word.span,
                    DiagnosticCode::UnknownOperator,
                    format!("Unknown operator '{name}'.{hint}"),
                );
            }
        })
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Parse<T>) -> Parse<Vec<T>> {
        let mut items = vec![item(self)?];
        while self.eat(",") {
            items.push(item(self)?);
        }
        Ok(items)
    }

    fn named_expr(&mut self) -> Parse<NamedExpr> {
        let mut name = None;
        if self.tokens.get(self.pos + 1).is_some_and(|t| t.is("=")) {
            name = Some(self.ident("a column name")?);
            self.pos += 1;
        }
        Ok(NamedExpr { name, expr: self.expr()? })
    }

    fn sort_key(&mut self) -> Parse<SortKey> {
        let expr = self.expr()?;
        let ascending = self.eat_keyword("asc");
        let descending = !ascending;
        if descending {
            self.eat_keyword("desc");
        }
        let mut nulls_first = ascending;
        if self.eat_keyword("nulls") {
            nulls_first = self.eat_keyword("first");
            if !nulls_first && !self.eat_keyword("last") {
                return self.expected("'first' or 'last'");
            }
        }
        Ok(SortKey { expr, descending, nulls_first })
    }

    fn node(&mut self, kind: ExprKind, span: Span, children_depth: usize) -> Parse<Expr> {
        let depth = children_depth + 1;
        if depth > MAX_EXPR_DEPTH {
            return self.too_deep(span);
        }
        Ok(Expr { kind, span, depth })
    }

    fn too_deep<T>(&mut self, span: Span) -> Parse<T> {
        self.fail(span, DiagnosticCode::LimitExceeded, "This expression is nested too deeply. Split it with 'extend'.")
    }

    fn expr(&mut self) -> Parse<Expr> {
        if self.depth >= MAX_EXPR_DEPTH {
            return self.too_deep(self.here());
        }
        self.depth += 1;
        let result = self.chain("or", ExprKind::Or, |p| p.chain("and", ExprKind::And, Self::comparison));
        self.depth -= 1;
        result
    }

    fn chain(
        &mut self,
        word: &str,
        build: fn(Vec<Expr>) -> ExprKind,
        mut operand: impl FnMut(&mut Self) -> Parse<Expr>,
    ) -> Parse<Expr> {
        let first = operand(self)?;
        if !self.at_keyword(word) {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat_keyword(word) {
            items.push(operand(self)?);
        }
        let span = items[0].span.to(self.previous());
        let depth = items.iter().map(|e| e.depth).max().unwrap_or(0);
        self.node(build(items), span, depth)
    }

    fn comparison(&mut self) -> Parse<Expr> {
        let left = self.additive()?;
        let result = self.comparison_tail(left)?;
        if self.comparison_operator().is_some() {
            return self.fail(self.here(), DiagnosticCode::Syntax, "Comparisons cannot be chained. Add parentheses.");
        }
        Ok(result)
    }

    /// The comparison operator at the current token: its word and whether it is negated.
    fn comparison_operator(&self) -> Option<(String, bool)> {
        let token = self.peek()?;
        match &token.tok {
            Tok::Punct(p) if ["==", "!=", "=~", "!~", "<", "<=", ">", ">="].contains(p) => {
                Some(((*p).to_owned(), false))
            }
            Tok::Bang(word) => Some((word.clone(), true)),
            Tok::Ident { name, quoted: false } if catalog::is_comparison_word(name) => Some((name.clone(), false)),
            _ => None,
        }
    }

    fn comparison_tail(&mut self, left: Expr) -> Parse<Expr> {
        let Some((word, negated)) = self.comparison_operator() else {
            return Ok(left);
        };
        let op_span = self.here();
        self.pos += 1;
        let binary = match word.as_str() {
            "==" => Some(BinaryOp::Eq),
            "!=" => Some(BinaryOp::Ne),
            "=~" => Some(BinaryOp::EqIgnoreCase),
            "!~" => Some(BinaryOp::NeIgnoreCase),
            "<" => Some(BinaryOp::Lt),
            "<=" => Some(BinaryOp::Le),
            ">" => Some(BinaryOp::Gt),
            ">=" => Some(BinaryOp::Ge),
            _ => None,
        };
        if let Some(op) = binary {
            let right = self.additive()?;
            return self.binary(op, left, right);
        }
        if word == "in" || word == "in~" {
            self.expect("(")?;
            let list = self.list(Self::expr)?;
            self.expect(")")?;
            let depth = list.iter().map(|e| e.depth).max().unwrap_or(0).max(left.depth);
            let span = left.span.to(self.previous());
            let kind = ExprKind::In { ignore_case: word == "in~", negated, item: Box::new(left), list };
            return self.node(kind, span, depth);
        }
        if word == "between" {
            self.expect("(")?;
            let low = self.expr()?;
            self.expect("..")?;
            let high = self.expr()?;
            self.expect(")")?;
            let depth = left.depth.max(low.depth).max(high.depth);
            let span = left.span.to(self.previous());
            let kind = ExprKind::Between { negated, item: Box::new(left), low: Box::new(low), high: Box::new(high) };
            return self.node(kind, span, depth);
        }
        let (base, ignore_case) = word.strip_suffix("_cs").map_or((word.as_str(), true), |w| (w, false));
        let op = match base {
            "contains" => TextOp::Contains,
            "startswith" => TextOp::StartsWith,
            "endswith" => TextOp::EndsWith,
            _ => {
                let bang = if negated { "!" } else { "" };
                let (code, hint) = if !catalog::is_comparison_word(&word) {
                    (DiagnosticCode::Syntax, "")
                } else if word.starts_with("has") {
                    (DiagnosticCode::Unsupported, " Use 'contains' to search for text.")
                } else {
                    (DiagnosticCode::Unsupported, "")
                };
                return self.fail(op_span, code, format!("The '{bang}{word}' operator is not supported.{hint}"));
            }
        };
        let right = self.additive()?;
        let depth = left.depth.max(right.depth);
        let span = left.span.to(right.span);
        let kind = ExprKind::Text { op, ignore_case, negated, left: Box::new(left), right: Box::new(right) };
        self.node(kind, span, depth)
    }

    fn binary(&mut self, op: BinaryOp, left: Expr, right: Expr) -> Parse<Expr> {
        let depth = left.depth.max(right.depth);
        let span = left.span.to(right.span);
        self.node(ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) }, span, depth)
    }

    fn additive(&mut self) -> Parse<Expr> {
        let mut left = self.multiplicative()?;
        loop {
            let op = if self.eat("+") {
                BinaryOp::Add
            } else if self.eat("-") {
                BinaryOp::Sub
            } else {
                return Ok(left);
            };
            let right = self.multiplicative()?;
            left = self.binary(op, left, right)?;
        }
    }

    fn multiplicative(&mut self) -> Parse<Expr> {
        let mut left = self.unary()?;
        loop {
            let op = if self.eat("*") {
                BinaryOp::Mul
            } else if self.eat("/") {
                BinaryOp::Div
            } else if self.eat("%") {
                BinaryOp::Mod
            } else {
                return Ok(left);
            };
            let right = self.unary()?;
            left = self.binary(op, left, right)?;
        }
    }

    fn unary(&mut self) -> Parse<Expr> {
        let start = self.here();
        if !self.eat("-") {
            return self.primary();
        }
        // Fold the sign into a number, because i64::MIN has no positive counterpart.
        let literal = match self.peek().map(|t| &t.tok) {
            Some(Tok::Long(v)) => 0_i64.checked_sub_unsigned(*v).map(Literal::Long),
            Some(Tok::Real(v)) => Some(Literal::Real(-v)),
            Some(Tok::Timespan(v)) => Some(Literal::Timespan(-v)),
            _ => {
                if self.at("-") {
                    return self.expected("a value");
                }
                let operand = self.primary()?;
                let (span, depth) = (start.to(operand.span), operand.depth);
                return self.node(ExprKind::Negate(Box::new(operand)), span, depth);
            }
        };
        let span = start.to(self.here());
        self.pos += 1;
        match literal {
            Some(literal) => self.node(ExprKind::Literal(literal), span, 0),
            None => self.fail(span, DiagnosticCode::InvalidValue, "This integer does not fit in 64 bits."),
        }
    }

    /// Reads the `.key`, `['key']`, and `[0]` after a name.
    fn path(&mut self, base: Expr) -> Parse<Expr> {
        let mut steps = Vec::new();
        loop {
            let start = self.here();
            let dot = self.eat(".");
            let step = match self.peek().map(|t| t.tok.clone()) {
                Some(Tok::Ident { name, quoted: true }) => {
                    self.pos += 1;
                    self.key(name)?
                }
                Some(Tok::Ident { name, quoted: false }) if dot => {
                    if catalog::needs_quotes_after_dot(&name) {
                        let message = format!("'{name}' is a KQL keyword. Write ['{name}'] without the dot.");
                        return self.fail(self.here(), DiagnosticCode::Syntax, message);
                    }
                    self.pos += 1;
                    self.key(name)?
                }
                _ if dot => return self.expected("a name after '.'"),
                Some(Tok::Punct("[")) => {
                    self.pos += 1;
                    // The lexer joins `['key']` into one token, but only without spaces.
                    if let Some(Tok::Str(name)) = self.peek().map(|t| t.tok.clone()) {
                        self.pos += 1;
                        let key = self.key(name)?;
                        self.expect("]")?;
                        key
                    } else {
                        PathStep::Index(self.path_index()?)
                    }
                }
                _ => break,
            };
            steps.push(step);
            if steps.len() > MAX_PATH_STEPS {
                let message = format!("A path cannot have more than {MAX_PATH_STEPS} parts.");
                return self.fail(start.to(self.previous()), DiagnosticCode::LimitExceeded, message);
            }
        }
        if steps.is_empty() {
            return Ok(base);
        }
        let (span, depth) = (base.span.to(self.previous()), base.depth);
        self.node(ExprKind::Path { base: Box::new(base), steps }, span, depth)
    }

    fn key(&mut self, name: String) -> Parse<PathStep> {
        let message = if name.is_empty() {
            "A key cannot be empty."
        } else if name.len() > MAX_KEY_BYTES {
            "A key cannot be longer than 256 bytes."
        } else if name.contains(['"', '\\']) || name.chars().any(char::is_control) {
            // SQLite versions differ in how they read these inside a path.
            "A key cannot contain a double quote, a backslash, or a control character."
        } else {
            return Ok(PathStep::Key(name));
        };
        self.fail(self.previous(), DiagnosticCode::InvalidValue, message)
    }

    /// Reads the rest of `[0]`, `[-1]`, or `[(-1)]`.
    fn path_index(&mut self) -> Parse<i64> {
        let parenthesis = self.eat("(");
        let negative = self.eat("-");
        let span = self.here();
        let Some(Tok::Long(value)) = self.peek().map(|t| t.tok.clone()) else {
            return self.fail(
                span,
                DiagnosticCode::Unsupported,
                "Only a text or integer literal can be used here, such as ['name'] or [0].",
            );
        };
        self.pos += 1;
        if parenthesis {
            self.expect(")")?;
        }
        self.expect("]")?;
        match i64::try_from(value) {
            Ok(value) if value <= i64::from(i32::MAX) => Ok(if negative { -value } else { value }),
            _ => self.fail(span, DiagnosticCode::InvalidValue, "This index is too large."),
        }
    }

    fn primary(&mut self) -> Parse<Expr> {
        let span = self.here();
        let Some(token) = self.peek().cloned() else {
            return self.expected("a value");
        };
        let literal = match token.tok {
            Tok::Long(v) => match i64::try_from(v) {
                Ok(v) => Literal::Long(v),
                Err(_) => {
                    return self.fail(span, DiagnosticCode::InvalidValue, "This integer does not fit in 64 bits.")
                }
            },
            Tok::Real(v) => Literal::Real(v),
            Tok::Timespan(v) => Literal::Timespan(v),
            Tok::DateTime(v) => Literal::DateTime(v),
            Tok::Str(v) => Literal::String(v),
            Tok::Ident { name, quoted: false } if name == "true" || name == "false" => Literal::Bool(name == "true"),
            Tok::Ident { name, quoted: false } if name == "null" => {
                return self.fail(
                    span,
                    DiagnosticCode::Unsupported,
                    "KQL has no 'null' keyword. Use isnull() to test for null.",
                );
            }
            Tok::Ident { name, quoted } => {
                self.pos += 1;
                if quoted || !self.eat("(") {
                    let base = self.node(ExprKind::Name(name), span, 0)?;
                    return self.path(base);
                }
                let args = if self.at(")") { Vec::new() } else { self.list(Self::expr)? };
                self.expect(")")?;
                let depth = args.iter().map(|e| e.depth).max().unwrap_or(0);
                let call_span = span.to(self.previous());
                return self.node(ExprKind::Call { name: Ident { name, span }, args }, call_span, depth);
            }
            Tok::Punct("(") => {
                self.pos += 1;
                let inner = self.expr()?;
                self.expect(")")?;
                return Ok(Expr { span: span.to(self.previous()), ..inner });
            }
            _ => return self.expected("a value"),
        };
        self.pos += 1;
        self.node(ExprKind::Literal(literal), span, 0)
    }
}
