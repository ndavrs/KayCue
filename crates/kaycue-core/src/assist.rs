//! Data for editor features: autocomplete and hover.

use crate::ast::PathStep;
use crate::binder::{bind, continue_path, visible_tables, Bound, Scope};
use crate::catalog::{self, Entry};
use crate::diagnostic::Span;
use crate::lexer::{lex, Tok, Token};
use crate::parser::parse;
use crate::schema::{AccessPolicy, Schema};
use crate::types::ScalarType;

/// What a [`CompletionItem`] refers to, so that a frontend can choose an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompletionKind {
    /// A table.
    Table,
    /// A column.
    Column,
    /// A tabular operator, such as `where`.
    Operator,
    /// A scalar function.
    Function,
    /// An aggregate function.
    Aggregate,
    /// Another word or symbol, such as `by` or `==`.
    Keyword,
}

/// One suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    /// The text to show.
    pub label: String,
    /// The text to insert. It differs from the label for names that need quoting.
    pub insert_text: String,
    /// What the suggestion refers to.
    pub kind: CompletionKind,
    /// A type or a signature.
    pub detail: String,
    /// An explanation, which can be empty.
    pub documentation: String,
}

/// The suggestions at one position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completions {
    /// The text that the chosen suggestion replaces.
    pub replace: Span,
    /// The suggestions, most relevant first.
    pub items: Vec<CompletionItem>,
}

/// Information about the word at one position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    /// The word that this describes.
    pub span: Span,
    /// A short title, such as `Level: string`.
    pub title: String,
    /// An explanation, which can be empty.
    pub documentation: String,
}

/// Moves an offset back to the start of a character that is inside the text.
fn clamp(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn bind_text(text: &str, schema: &Schema, policy: &AccessPolicy) -> Option<Bound> {
    bind(&parse(text).0, schema, policy, None).ok()
}

fn entries(kind: CompletionKind, entries: &[Entry]) -> impl Iterator<Item = CompletionItem> + '_ {
    entries.iter().map(move |e| CompletionItem {
        label: e.name.into(),
        insert_text: e.name.into(),
        kind,
        detail: e.signature.into(),
        documentation: e.doc.into(),
    })
}

fn words<'a>(words: &'a [&'a str]) -> impl Iterator<Item = CompletionItem> + 'a {
    words.iter().map(|w| CompletionItem {
        label: (*w).into(),
        insert_text: (*w).into(),
        kind: CompletionKind::Keyword,
        detail: String::new(),
        documentation: String::new(),
    })
}

fn columns(scope: &Scope) -> impl Iterator<Item = CompletionItem> + '_ {
    scope.columns.iter().map(|c| CompletionItem {
        label: c.name.clone(),
        insert_text: catalog::quote_name(&c.name),
        kind: CompletionKind::Column,
        detail: c.ty.to_string(),
        documentation: String::new(),
    })
}

pub(crate) fn complete(text: &str, offset: usize, schema: &Schema, policy: &AccessPolicy) -> Completions {
    let offset = clamp(text, offset);
    let before = &text[..offset];
    let lexed = lex(before);
    let mut tokens = lexed.tokens;
    let mut replace = Span::new(offset, offset);
    let nothing = |replace| Completions { replace, items: Vec::new() };
    if lexed.ends_in_text {
        return nothing(replace);
    }
    // The word being typed is not context. It is what the suggestion will replace.
    if let Some(last) = tokens.last().filter(|t| t.span.end == offset) {
        match last.tok {
            Tok::Ident { quoted: false, .. } | Tok::Bang(_) => {
                replace = last.span;
                tokens.pop();
            }
            Tok::Ident { .. } | Tok::Long(_) | Tok::Real(_) | Tok::Timespan(_) => return nothing(replace),
            _ => {}
        }
    }
    let items = match tokens.iter().rposition(|t| t.is("|")) {
        None if tokens.is_empty() => visible_tables(schema, policy)
            .map(|t| CompletionItem {
                label: t.name.clone(),
                insert_text: catalog::quote_table(&t.name),
                kind: CompletionKind::Table,
                detail: "table".into(),
                documentation: String::new(),
            })
            .collect(),
        None => Vec::new(),
        Some(pipe) => {
            let bound = bind_text(&before[..tokens[pipe].span.start], schema, policy);
            let scope = bound.and_then(|b| b.scopes.last().cloned()).unwrap_or_default();
            let rest = &tokens[pipe + 1..];
            if rest.last().is_some_and(|t| t.is(".")) {
                key_items(&rest[..rest.len() - 1], &scope)
            } else {
                operator_items(rest, &scope)
            }
        }
    };
    let typed = before[replace.start..].to_ascii_lowercase();
    let items = items.into_iter().filter(|i| i.label.to_ascii_lowercase().starts_with(&typed)).collect();
    Completions { replace, items }
}

/// Splits tokens such as `input.a['b'][0]` into the name at the start and its path. The tokens can have
/// others before them.
fn split_path(tokens: &[Token]) -> Option<(&str, Vec<PathStep>)> {
    let base = without_path(tokens);
    let Tok::Ident { name, .. } = &base.last()?.tok else { return None };
    let steps = tokens[base.len()..].iter().filter_map(|t| match &t.tok {
        Tok::Ident { name, .. } | Tok::Str(name) => Some(PathStep::Key(name.clone())),
        Tok::Long(_) => Some(PathStep::Index(0)),
        _ => None,
    });
    Some((name, steps.collect()))
}

/// The declared keys that can follow a path.
fn key_items(tokens: &[Token], scope: &Scope) -> Vec<CompletionItem> {
    let Some((name, steps)) = split_path(tokens) else { return Vec::new() };
    let Some(column) = scope.find(name) else { return Vec::new() };
    let mut items: Vec<CompletionItem> = Vec::new();
    for path in column.paths.iter() {
        let Some([PathStep::Key(key), rest @ ..]) = continue_path(&path.steps, &steps) else { continue };
        // The key can also be only a part of this path, and then its value is an object or array.
        let ty = if rest.is_empty() { path.ty } else { ScalarType::Dynamic };
        match items.iter_mut().find(|i| i.label == *key) {
            Some(item) if rest.is_empty() => item.detail = ty.to_string(),
            Some(_) => {}
            None => items.push(CompletionItem {
                label: key.clone(),
                insert_text: catalog::quote_key(key),
                kind: CompletionKind::Column,
                detail: ty.to_string(),
                documentation: String::new(),
            }),
        }
    }
    items
}

/// Suggestions inside one operator, given the complete tokens after the `|`.
fn operator_items(tokens: &[Token], scope: &Scope) -> Vec<CompletionItem> {
    let Some((first, rest)) = tokens.split_first() else {
        return entries(CompletionKind::Operator, catalog::OPERATORS).collect();
    };
    let scalars = || columns(scope).chain(entries(CompletionKind::Function, catalog::FUNCTIONS));
    let has_by = rest.iter().any(|t| t.keyword() == Some("by"));
    let operand = expects_operand(rest);
    match first.keyword().unwrap_or("") {
        "where" | "filter" if operand => scalars().collect(),
        "where" | "filter" => comparisons(rest, scope),
        "extend" | "project" if operand => scalars().collect(),
        "distinct" if rest.is_empty() => columns(scope).chain(words(&["*"])).collect(),
        "distinct" if operand => columns(scope).collect(),
        "summarize" if has_by && operand => scalars().collect(),
        "summarize" if operand => {
            let depth = rest.iter().fold(0_i32, |d, t| d + i32::from(t.is("(")) - i32::from(t.is(")")));
            let aggregates = entries(CompletionKind::Aggregate, catalog::AGGREGATES);
            if depth > 0 {
                scalars().collect()
            } else {
                aggregates.chain(words(&["by"])).collect()
            }
        }
        "summarize" if !has_by => words(&["by"]).collect(),
        "sort" | "order" | "top" if !has_by => {
            let ready = first.keyword() != Some("top") || !rest.is_empty();
            if ready {
                words(&["by"]).collect()
            } else {
                Vec::new()
            }
        }
        "sort" | "order" | "top" if operand => scalars().collect(),
        "sort" | "order" | "top" => match rest.last().and_then(Token::keyword) {
            Some("nulls") => words(&["first", "last"]).collect(),
            Some("first" | "last") => Vec::new(),
            Some("asc" | "desc") => words(&["nulls"]).collect(),
            _ => words(&["asc", "desc", "nulls"]).collect(),
        },
        _ => Vec::new(),
    }
}

/// Whether a value comes next, as opposed to an operator.
fn expects_operand(tokens: &[Token]) -> bool {
    let Some(last) = tokens.last() else {
        return true;
    };
    match &last.tok {
        Tok::Punct(p) => *p != ")" && *p != "]",
        Tok::Bang(_) => true,
        Tok::Ident { name, quoted: false } => {
            matches!(name.as_str(), "and" | "or" | "by") || catalog::is_comparison_word(name)
        }
        _ => false,
    }
}

/// Removes a path such as `.a['b'][0]` from the end, so that the name before it is last.
fn without_path(mut tokens: &[Token]) -> &[Token] {
    while let Some(last) = tokens.len().checked_sub(1) {
        let start = if tokens[last].is("]") {
            tokens.iter().rposition(|t| t.is("[")).unwrap_or(0)
        } else if is_path_key(tokens, last) {
            last - usize::from(tokens[last - 1].is("."))
        } else {
            break;
        };
        tokens = &tokens[..start];
    }
    tokens
}

fn comparisons(tokens: &[Token], scope: &Scope) -> Vec<CompletionItem> {
    let column = match without_path(tokens) {
        // A column on the right of a comparison is followed by `and` or `or`.
        [.., before, Token { tok: Tok::Ident { name, .. }, .. }]
            if matches!(before.keyword(), Some("and" | "or")) || before.is("(") =>
        {
            scope.find(name)
        }
        [Token { tok: Tok::Ident { name, .. }, .. }] => scope.find(name),
        _ => None,
    };
    let word_operators = || entries(CompletionKind::Keyword, catalog::comparison_words());
    match column.map(|c| c.ty) {
        // Without a conversion, a dynamic value works only like text or a Boolean.
        Some(ScalarType::String | ScalarType::Dynamic) => words(&["==", "!=", "=~", "!~"])
            .chain(word_operators().filter(|e| e.label != "between"))
            .chain(words(&[
                "!in",
                "!in~",
                "!contains",
                "!contains_cs",
                "!startswith",
                "!startswith_cs",
                "!endswith",
                "!endswith_cs",
            ]))
            .collect(),
        Some(ScalarType::Bool) => words(&["and", "or", "==", "!="]).collect(),
        Some(_) => words(&["==", "!=", "<", "<=", ">", ">="])
            .chain(word_operators().filter(|e| e.label == "in" || e.label == "between"))
            .chain(words(&["!in", "!between"]))
            .collect(),
        None => words(&["and", "or"]).collect(),
    }
}

/// Whether this name is a key inside a dynamic value, such as `b` in `a.b` and `a['b']`.
fn is_path_key(tokens: &[Token], index: usize) -> bool {
    let Some(before) = index.checked_sub(1).map(|i| &tokens[i]) else { return false };
    match (&before.tok, &tokens[index].tok) {
        (Tok::Punct("."), _) => true,
        (Tok::Punct("]"), Tok::Ident { quoted: true, .. }) => true,
        (Tok::Ident { name, quoted }, Tok::Ident { quoted: true, .. }) => {
            let keyword = !quoted
                && (matches!(name.as_str(), "and" | "or" | "by")
                    || catalog::is_comparison_word(name)
                    || catalog::find(catalog::OPERATORS, name).is_some());
            !keyword
        }
        _ => false,
    }
}

pub(crate) fn hover(text: &str, offset: usize, schema: &Schema, policy: &AccessPolicy) -> Option<Hover> {
    let offset = clamp(text, offset);
    let tokens = lex(text).tokens;
    // Between two adjacent tokens, prefer the one that starts at the offset.
    let index = tokens.iter().rposition(|t| t.span.start <= offset && offset <= t.span.end)?;
    let index = if matches!(tokens[index].tok, Tok::Ident { .. } | Tok::Bang(_)) || tokens[index].span.start < offset {
        index
    } else {
        index.checked_sub(1).filter(|i| tokens[*i].span.end == offset)?
    };
    let token = &tokens[index];
    let describe =
        |entry: &Entry| Hover { span: token.span, title: entry.signature.into(), documentation: entry.doc.into() };
    let name = match &token.tok {
        Tok::Ident { name, .. } => name,
        Tok::Bang(word) => return catalog::find(catalog::comparison_words(), word).map(describe),
        _ => return None,
    };
    let pipes = tokens[..index].iter().filter(|t| t.is("|")).count();
    if is_path_key(&tokens, index) {
        let bound = bind_text(text, schema, policy)?;
        let (base, steps) = split_path(&tokens[..=index])?;
        let paths = &bound.scopes.get(pipes.checked_sub(1)?)?.find(base)?.paths;
        let rests: Vec<_> = paths.iter().filter_map(|p| Some((continue_path(&p.steps, &steps)?, p.ty))).collect();
        // If only longer paths are declared, the value is an object or array.
        let ty = rests.iter().find(|(rest, _)| rest.is_empty()).map_or(ScalarType::Dynamic, |(_, ty)| *ty);
        let declared = !rests.is_empty();
        return declared.then(|| Hover {
            span: token.span,
            title: format!("{name}: {ty}"),
            documentation: String::new(),
        });
    }
    if pipes == 0 {
        let table = visible_tables(schema, policy).find(|t| index == 0 && t.name == *name)?;
        return Some(Hover { span: token.span, title: format!("{}: table", table.name), documentation: String::new() });
    }
    if let Some(word) = token.keyword() {
        if tokens[index - 1].is("|") {
            return catalog::find(catalog::OPERATORS, word).map(describe);
        }
        if tokens.get(index + 1).is_some_and(|t| t.is("(")) {
            let functions = [catalog::FUNCTIONS, catalog::AGGREGATES, catalog::comparison_words()];
            if let Some(entry) = functions.iter().find_map(|f| catalog::find(f, word)) {
                return Some(describe(entry));
            }
        }
    }
    let scopes = bind_text(text, schema, policy)?.scopes;
    // `x = ...` names a new column, which exists only after this operator.
    let is_new = tokens.get(index + 1).is_some_and(|t| t.is("="));
    let column = scopes.get(pipes - usize::from(!is_new)).and_then(|s| s.find(name));
    if let Some(column) = column {
        return Some(Hover {
            span: token.span,
            title: format!("{}: {}", column.name, column.ty),
            documentation: String::new(),
        });
    }
    catalog::find(catalog::comparison_words(), token.keyword()?).map(describe)
}
