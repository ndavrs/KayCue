//! The operators and functions that KayCue supports, with the text that hover and
//! autocomplete show for them.

/// A named part of the language.
pub(crate) struct Entry {
    pub name: &'static str,
    pub signature: &'static str,
    pub doc: &'static str,
}

const fn entry(name: &'static str, signature: &'static str, doc: &'static str) -> Entry {
    Entry { name, signature, doc }
}

pub(crate) const OPERATORS: &[Entry] = &[
    entry("where", "where predicate", "Keeps the rows for which the predicate is true."),
    entry("project", "project column, name = expression, ...", "Selects and computes the output columns."),
    entry(
        "extend",
        "extend name = expression, ...",
        "Adds computed columns, or replaces columns that have the same name.",
    ),
    entry("summarize", "summarize name = aggregate, ... by group, ...", "Computes aggregates for each group of rows."),
    entry(
        "sort",
        "sort by expression [asc | desc] [nulls first | nulls last], ...",
        "Sorts the rows. The default is descending.",
    ),
    entry("order", "order by expression [asc | desc] [nulls first | nulls last], ...", "The same as 'sort'."),
    entry(
        "top",
        "top count by expression [asc | desc] [nulls first | nulls last]",
        "Returns the first rows after sorting. The default is descending.",
    ),
    entry("take", "take count", "Returns up to this many rows. Without a sort, any rows may be returned."),
    entry("limit", "limit count", "The same as 'take'."),
    entry("count", "count", "Returns the number of rows in a column named Count."),
    entry("distinct", "distinct column, ... | distinct *", "Returns each distinct combination of the columns once."),
];

pub(crate) const UNSUPPORTED_OPERATORS: &[&str] = &[
    "as",
    "consume",
    "evaluate",
    "facet",
    "find",
    "fork",
    "getschema",
    "graph-match",
    "invoke",
    "join",
    "lookup",
    "make",
    "mv",
    "parse",
    "partition",
    "range",
    "reduce",
    "render",
    "sample",
    "scan",
    "search",
    "serialize",
    "union",
];

pub(crate) const FUNCTIONS: &[Entry] = &[
    entry("ago", "ago(timespan) -> datetime", "The current UTC time minus the timespan."),
    entry(
        "bin",
        "bin(value, size)",
        "Rounds the value down to a multiple of the size. Works on numbers and datetimes.",
    ),
    entry("coalesce", "coalesce(value, value, ...)", "The first value that is not null."),
    entry(
        "iff",
        "iff(condition, then, else)",
        "The second argument if the condition is true, and otherwise the third.",
    ),
    entry("iif", "iif(condition, then, else)", "The same as iff()."),
    entry("isempty", "isempty(value) -> bool", "True if the value is null or an empty string."),
    entry("isnotempty", "isnotempty(value) -> bool", "True if the value is neither null nor an empty string."),
    entry("isnotnull", "isnotnull(value) -> bool", "True if the value is not null."),
    entry("isnull", "isnull(value) -> bool", "True if the value is null."),
    entry("not", "not(condition) -> bool", "Reverses a condition."),
    entry("now", "now() -> datetime", "The current UTC time, which is the same throughout one query."),
    entry("strcat", "strcat(text, text, ...) -> string", "Joins strings. A null counts as an empty string."),
    entry("tobool", "tobool(dynamic) -> bool", "Converts a JSON value. The result is null if it is not a Boolean."),
    entry("todouble", "todouble(dynamic) -> real", "The same as toreal()."),
    entry("tolong", "tolong(dynamic) -> long", "Converts a JSON value. The result is null if it is not an integer."),
    entry("toreal", "toreal(dynamic) -> real", "Converts a JSON value. The result is null if it is not a number."),
    entry(
        "tostring",
        "tostring(dynamic) -> string",
        "Converts a JSON value to text. Null gives an empty string. An object or array makes the query fail.",
    ),
    entry("strlen", "strlen(text) -> long", "The number of characters in the string."),
];

pub(crate) const AGGREGATES: &[Entry] = &[
    entry("avg", "avg(value)", "The average of numbers as a real, or of timespans as a timespan, ignoring nulls."),
    entry("count", "count() -> long", "The number of rows."),
    entry("countif", "countif(condition) -> long", "The number of rows for which the condition is true."),
    entry("dcount", "dcount(value) -> long", "The exact number of distinct values, ignoring nulls."),
    entry("max", "max(value)", "The largest value, ignoring nulls."),
    entry("min", "min(value)", "The smallest value, ignoring nulls."),
    entry("sum", "sum(value)", "The sum of numbers or timespans, ignoring nulls. The sum of no values is 0."),
];

/// Functions that exist in KQL but not here, with the reason or an alternative.
pub(crate) fn unsupported_function(name: &str) -> Option<&'static str> {
    Some(match name {
        "tolower" | "toupper" => {
            " Databases convert non-ASCII letters differently. Use '=~' to compare text and ignore case."
        }
        "dcountif" | "sumif" | "avgif" | "minif" | "maxif" => {
            " Filter with 'where' first, or use iff() inside the aggregate."
        }
        "percentile" | "percentiles" | "stdev" | "variance" | "arg_max" | "arg_min" | "make_list" | "make_set"
        | "take_any" | "any" | "startofday" | "startofweek" | "startofmonth" | "startofyear" | "endofday"
        | "format_datetime" | "datetime_part" | "datetime_diff" | "datetime_add" | "toint" | "todatetime"
        | "toboolean" | "totimespan" | "substring" | "split" | "extract" | "replace_string" | "replace_regex"
        | "trim" | "indexof" | "case" | "round" | "floor" | "ceiling" | "abs" | "sqrt" | "pow" | "log" | "exp"
        | "parse_json" | "todynamic" | "dynamic" | "int" | "long" | "real" | "double" | "decimal" | "guid" | "bool"
        | "hash" => "",
        _ => return None,
    })
}

/// Comparison operators that are words. Some are recognized only to report them clearly.
const COMPARISON_WORDS: &[Entry] = &[
    entry("in", "value in (literal, ...)", "True if the value equals one of the literals."),
    entry("in~", "text in~ (literal, ...)", "Like 'in', but ignores the case of ASCII letters."),
    entry("between", "value between (low .. high)", "True if the value is in the range, including both ends."),
    entry(
        "contains",
        "text contains text",
        "True if the left side contains the right side. Ignores the case of ASCII letters.",
    ),
    entry("contains_cs", "text contains_cs text", "Like 'contains', but case-sensitive."),
    entry(
        "startswith",
        "text startswith text",
        "True if the left side starts with the right side. Ignores the case of ASCII letters.",
    ),
    entry("startswith_cs", "text startswith_cs text", "Like 'startswith', but case-sensitive."),
    entry(
        "endswith",
        "text endswith text",
        "True if the left side ends with the right side. Ignores the case of ASCII letters.",
    ),
    entry("endswith_cs", "text endswith_cs text", "Like 'endswith', but case-sensitive."),
];

const UNSUPPORTED_WORDS: &[&str] =
    &["has", "has_cs", "has_any", "has_all", "hasprefix", "hasprefix_cs", "hassuffix", "hassuffix_cs", "matches"];

pub(crate) fn is_comparison_word(word: &str) -> bool {
    UNSUPPORTED_WORDS.contains(&word) || COMPARISON_WORDS.iter().any(|e| e.name == word)
}

pub(crate) fn comparison_words() -> &'static [Entry] {
    COMPARISON_WORDS
}

pub(crate) fn find<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    entries.iter().find(|e| e.name == name)
}

/// Words that Kusto does not accept after the dot in `value.key`. They need `value['key']`.
pub(crate) fn needs_quotes_after_dot(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "or"
            | "in"
            | "between"
            | "contains"
            | "by"
            | "asc"
            | "desc"
            | "true"
            | "false"
            | "null"
            | "datetime"
            | "date"
            | "timespan"
            | "time"
            | "where"
            | "project"
            | "has"
            | "has_any"
            | "startswith"
            | "endswith"
            | "union"
            | "of"
            | "to"
            | "first"
            | "last"
            | "materialize"
            | "print"
            | "invoke"
            | "as"
            | "search"
            | "find"
            | "sample"
            | "dynamic"
            | "long"
            | "int"
            | "real"
            | "string"
            | "decimal"
            | "double"
            | "set"
            | "title"
    ) || is_comparison_word(name)
}

/// Writes a key the way it must appear after the dot in `value.key`. The form `value.['key']` is
/// also valid.
pub(crate) fn quote_key(key: &str) -> String {
    if is_plain(key) && !needs_quotes_after_dot(key) {
        key.to_owned()
    } else {
        in_brackets(key)
    }
}

fn is_plain(name: &str) -> bool {
    name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.bytes().next().is_some_and(|b| !b.is_ascii_digit())
}

fn in_brackets(name: &str) -> String {
    format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "or"
            | "by"
            | "asc"
            | "desc"
            | "nulls"
            | "true"
            | "false"
            | "null"
            | "let"
            | "datetime"
            | "date"
            | "timespan"
            | "time"
    ) || is_comparison_word(name)
}

/// Words that start a statement in KQL. A table with such a name needs `['name']`, as in Kusto.
pub(crate) fn is_statement(word: &str) -> bool {
    matches!(word, "find" | "print" | "search" | "union")
}

/// Writes the name of a table the way it must appear at the start of a query.
pub(crate) fn quote_table(name: &str) -> String {
    if is_statement(name) {
        in_brackets(name)
    } else {
        quote_name(name)
    }
}

/// Writes a name the way it must appear in a query.
pub(crate) fn quote_name(name: &str) -> String {
    if is_plain(name) && !is_reserved(name) {
        name.to_owned()
    } else {
        in_brackets(name)
    }
}

/// A " Did you mean ...?" suffix, or an empty string if nothing is close.
pub(crate) fn did_you_mean<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> String {
    // Comparing very long names is slow, and a suggestion for them is not useful.
    if name.len() > 64 {
        return String::new();
    }
    let lower = name.to_ascii_lowercase();
    candidates
        .filter(|c| c.len() <= 64)
        .map(|c| (edit_distance(&lower, &c.to_ascii_lowercase()), c))
        .filter(|(distance, _)| *distance <= 1 + name.len() / 5)
        .min()
        .map_or(String::new(), |(_, c)| format!(" Did you mean '{c}'?"))
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(ca != *cb);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}
