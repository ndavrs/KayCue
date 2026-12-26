//! JSON paths and conversions.
//!
//! Inside the query, a dynamic value is `jsonb` on Postgres, `JSON` on MySQL, and JSON text on
//! SQLite. A JSON null never occurs, because the scan and every path turn it into SQL null.
//!
//! The databases' own casts disagree about almost every unusual value, so each conversion tests
//! the type and the text itself. The rules are in the documentation of [`ExprKind::Convert`].

use super::{Dialect, Writer};
use crate::plan::*;
use crate::types::{ScalarType, Value};

/// How often the longest conversion below repeats its operand.
pub(crate) const CONVERT_COPIES: u64 = 50;

// These patterns do not use `?`, because some drivers mistake it for a parameter.

/// Text that is a number, but not one that every reader accepts: `+5`, ` 5 `, `5.`, `.5`, or `0x1F`.
const LOOSE_NUMBER: &str = "[[:space:]]*[+-]{0,1}([0-9]+([.][0-9]+){0,1}([eE][+-]{0,1}[0-9]+){0,1}|[0-9]+[.]|[.][0-9]+([eE][+-]{0,1}[0-9]+){0,1}|0[xX][0-9a-fA-F]+)[[:space:]]*";
const NUMBER: &str = "-{0,1}[0-9]+([.][0-9]+){0,1}([eE][+-]{0,1}[0-9]+){0,1}";
const INTEGER: &str = "-{0,1}[0-9]+";
const NOT_FINITE: &str = "[[:space:]]*[+-]{0,1}([nN][aA][nN]|[iI][nN][fF]([iI][nN][iI][tT][yY]){0,1})[[:space:]]*";
const LOOSE_BOOL: &str = "[[:space:]]*([tT][rR][uU][eE]|[fF][aA][lL][sS][eE])[[:space:]]*";

const LONG_RANGE: &str = "BETWEEN -9223372036854775808 AND 9223372036854775807";
/// 2^53. Every whole `real` up to here is exact.
const EXACT: &str = "9007199254740992";

impl Writer {
    pub(super) fn path(&mut self, base: &Expr, steps: &[PathStep]) -> String {
        match self.dialect {
            Dialect::Postgres => {
                // In strict mode, an index works only on an array and a key only on an object. The
                // last argument turns the resulting errors into null.
                let base = self.value(base);
                let path = self.param(Value::String(format!("strict {}", path_text(steps, "[last", "]"))));
                format!(
                    "NULLIF(jsonb_path_query_first({base}, CAST(CAST({path} AS text) AS jsonpath), '{{}}', true), 'null')"
                )
            }
            Dialect::MySql => {
                // MySQL treats any other value as an array with one element, so each value that
                // has an index must be an array.
                let mut tests = Vec::new();
                for (i, step) in steps.iter().enumerate() {
                    if matches!(step, PathStep::Index(_)) {
                        let array = self.extract(base, &steps[..i]);
                        tests.push(format!("JSON_TYPE({array}) = 'ARRAY'"));
                    }
                }
                let value = format!("NULLIF({}, CAST('null' AS JSON))", self.extract(base, steps));
                if tests.is_empty() {
                    value
                } else {
                    format!("(CASE WHEN {} THEN {value} END)", tests.join(" AND "))
                }
            }
            Dialect::Sqlite => {
                let base = self.value(base);
                let path = self.param(Value::String(path_text(steps, "[#", "]")));
                format!("NULLIF({base} -> CAST({path} AS TEXT), 'null')")
            }
        }
    }

    fn extract(&mut self, base: &Expr, steps: &[PathStep]) -> String {
        let base = self.value(base);
        if steps.is_empty() {
            return base;
        }
        let path = self.param(Value::String(path_text(steps, "[last", "]")));
        format!("JSON_EXTRACT({base}, CONVERT({path} USING utf8mb4))")
    }

    pub(super) fn empty_json(&mut self, e: &Expr) -> String {
        self.fill(
            e,
            match self.dialect {
                Dialect::Postgres => "({x} IS NULL OR {x} = '\"\"')",
                Dialect::MySql => "({x} IS NULL OR {x} = CAST('\"\"' AS JSON))",
                Dialect::Sqlite => "({x} IS NULL OR {x} = '\"\"')",
            },
        )
    }

    pub(super) fn convert(&mut self, e: &Expr, to: ScalarType) -> String {
        let template = conversion(self.dialect, to);
        self.fill(e, &template)
    }

    pub(super) fn scalar(&mut self, e: &Expr, to: ScalarType) -> String {
        let template = scalar(self.dialect, to);
        self.fill(e, &template)
    }

    /// Writes the operand at each `{x}`, in the order of the text, because each copy has its own
    /// parameters.
    fn fill(&mut self, e: &Expr, template: &str) -> String {
        let mut parts = template.split("{x}");
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            out.push_str(&self.value(e));
            out.push_str(part);
        }
        out
    }
}

/// Writes a path such as `$."a"[0]`. The parser rejects keys that would need an escape.
fn path_text(steps: &[PathStep], from_end: &str, close: &str) -> String {
    let mut path = String::from("$");
    for step in steps {
        match step {
            PathStep::Key(key) => path.push_str(&format!(".\"{key}\"")),
            PathStep::Index(index) if *index >= 0 => path.push_str(&format!("[{index}]")),
            // `last` is already the first element from the end, and `#` is the one after it.
            PathStep::Index(index) if from_end == "[last" => path.push_str(&format!("[last-{}{close}", -index - 1)),
            PathStep::Index(index) => path.push_str(&format!("{from_end}{index}{close}")),
        }
    }
    path
}

fn conversion(dialect: Dialect, to: ScalarType) -> String {
    match dialect {
        Dialect::Postgres => postgres(to, false),
        Dialect::MySql => mysql(to, false),
        Dialect::Sqlite => sqlite(to, false),
    }
}

fn scalar(dialect: Dialect, to: ScalarType) -> String {
    match (dialect, to) {
        (Dialect::Postgres, ScalarType::String) => {
            "(CASE WHEN jsonb_typeof({x}) = 'string' THEN {x} #>> '{}' END)".into()
        }
        (Dialect::MySql, ScalarType::String) => {
            super::exact_text("(CASE WHEN JSON_TYPE({x}) = 'STRING' THEN JSON_UNQUOTE({x}) END)")
        }
        (Dialect::Sqlite, ScalarType::String) => "(CASE json_type({x}) WHEN 'text' THEN {x} ->> '$' END)".into(),
        (Dialect::Postgres, _) => postgres(to, true),
        (Dialect::MySql, _) => mysql(to, true),
        (Dialect::Sqlite, _) => sqlite(to, true),
    }
}

/// If `only_bool` is set, a number or text that `tobool()` would convert to a Boolean fails instead.
fn postgres(to: ScalarType, only_bool: bool) -> String {
    let ty = "jsonb_typeof({x})";
    let text = "({x} #>> '{}')";
    let number = "CAST({x} AS numeric)";
    let real = format!("CAST({number} AS double precision)");
    let matches = |pattern: &str| format!("{text} ~ '^({pattern})$'");
    // The text cannot be an integer, so this fails with a message that names the problem.
    let fail = |to: &str| format!("CAST(CAST('KayCue cannot convert this ' || {ty} AS integer) AS {to})");
    match to {
        ScalarType::String => {
            let digits = format!("length(ltrim(replace(replace(CAST({real} AS text), '-', ''), '.', ''), '0'))");
            format!(
                "(CASE WHEN {{x}} IS NULL THEN '' WHEN {ty} IN ('string', 'boolean') THEN {text} \
                 WHEN {ty} <> 'number' THEN {fail} \
                 WHEN {number} = trunc({number}) AND {number} {LONG_RANGE} \
                 AND (scale({number}) = 0 OR abs({number}) <= {EXACT}) THEN CAST(CAST({number} AS bigint) AS text) \
                 WHEN {number} <> trunc({number}) AND abs({number}) BETWEEN 0.0001 AND 100000000000000 \
                 THEN CASE WHEN {digits} <= 15 THEN CAST({real} AS text) ELSE {fail} END ELSE {fail} END)",
                fail = fail("text")
            )
        }
        ScalarType::Long => format!(
            "(CASE {ty} WHEN 'number' THEN CASE WHEN {number} <> trunc({number}) THEN {fail} \
             WHEN {number} {LONG_RANGE} THEN CAST({number} AS bigint) END \
             WHEN 'string' THEN CASE WHEN {integer} \
             THEN CASE WHEN CAST({text} AS numeric) {LONG_RANGE} THEN CAST({text} AS bigint) END \
             WHEN {loose} THEN {fail} END WHEN 'boolean' THEN {fail} END)",
            fail = fail("bigint"),
            integer = matches(INTEGER),
            loose = matches(LOOSE_NUMBER),
        ),
        ScalarType::Real => format!(
            "(CASE {ty} WHEN 'number' THEN CASE WHEN abs({number}) <= 1.7976931348623157e308 THEN {real} END \
             WHEN 'string' THEN CASE WHEN {exact} THEN CAST({text} AS double precision) \
             WHEN {loose} OR {not_finite} THEN {fail} END WHEN 'boolean' THEN {fail} END)",
            fail = fail("double precision"),
            exact = matches(NUMBER),
            loose = matches(LOOSE_NUMBER),
            not_finite = matches(NOT_FINITE),
        ),
        _ if only_bool => format!(
            "(CASE {ty} WHEN 'boolean' THEN {text} = 'true' WHEN 'number' THEN {fail} \
             WHEN 'string' THEN CASE WHEN {loose} OR {loose_bool} THEN {fail} END END)",
            fail = fail("boolean"),
            loose = matches(LOOSE_NUMBER),
            loose_bool = matches(LOOSE_BOOL),
        ),
        _ => format!(
            "(CASE {ty} WHEN 'boolean' THEN {text} = 'true' \
             WHEN 'number' THEN CASE WHEN {number} <> trunc({number}) THEN {fail} ELSE {number} <> 0 END \
             WHEN 'string' THEN CASE WHEN {text} IN ('true', 'false') THEN {text} = 'true' \
             WHEN {loose} OR {loose_bool} THEN {fail} END END)",
            fail = fail("boolean"),
            loose = matches(LOOSE_NUMBER),
            loose_bool = matches(LOOSE_BOOL),
        ),
    }
}

fn mysql(to: ScalarType, only_bool: bool) -> String {
    let ty = "JSON_TYPE({x})";
    // The default comparison would ignore spaces at the end.
    let text = super::exact_text("JSON_UNQUOTE({x})");
    let real = "CAST({x} AS DOUBLE)";
    let is_real = "'DOUBLE', 'DECIMAL'";
    let fits = "CAST({x} AS UNSIGNED) <= 9223372036854775807";
    // `$` also matches before a line break at the end, so the text gets a visible end.
    let matches = |pattern: &str| format!("REGEXP_LIKE(CONCAT({text}, '!'), '^({pattern})!$')");
    let fail = format!("(9223372036854775807 + LENGTH({ty}))");
    match to {
        ScalarType::String => {
            // This is the shortest text, so it has as many digits as the number needs.
            let digits = format!("LENGTH(TRIM(LEADING '0' FROM REPLACE(REPLACE(CAST({real} AS CHAR), '-', ''), '.', '')))");
            let sql = format!(
                "(CASE WHEN {{x}} IS NULL THEN '' WHEN {ty} = 'STRING' THEN JSON_UNQUOTE({{x}}) \
                 WHEN {ty} IN ('BOOLEAN', 'INTEGER') THEN CAST({{x}} AS CHAR) \
                 WHEN {ty} = 'UNSIGNED INTEGER' AND {fits} THEN CAST({{x}} AS CHAR) \
                 WHEN {ty} IN ({is_real}) THEN CASE \
                 WHEN {real} = FLOOR({real}) AND ABS({real}) <= {EXACT} THEN CAST(CAST({real} AS SIGNED) AS CHAR) \
                 WHEN {real} <> FLOOR({real}) AND ABS({real}) BETWEEN 0.0001 AND 100000000000000 AND {digits} <= 15 \
                 THEN CAST({real} AS CHAR) ELSE CAST({fail} AS CHAR) END ELSE CAST({fail} AS CHAR) END)"
            );
            super::exact_text(&sql)
        }
        ScalarType::Long => format!(
            "(CASE WHEN {ty} = 'INTEGER' THEN CAST({{x}} AS SIGNED) \
             WHEN {ty} = 'UNSIGNED INTEGER' THEN CASE WHEN {fits} THEN CAST({{x}} AS SIGNED) END \
             WHEN {ty} IN ({is_real}) THEN CASE WHEN ABS({real}) >= 9.3e18 THEN NULL \
             WHEN {real} = FLOOR({real}) AND ABS({real}) <= {EXACT} THEN CAST({real} AS SIGNED) ELSE {fail} END \
             WHEN {ty} = 'STRING' THEN CASE WHEN {integer} THEN \
             CASE WHEN CAST({text} AS DECIMAL(65, 0)) {LONG_RANGE} THEN CAST({text} AS SIGNED) END \
             WHEN {loose} THEN {fail} END WHEN {ty} = 'BOOLEAN' THEN {fail} END)",
            integer = matches(INTEGER),
            loose = matches(LOOSE_NUMBER),
        ),
        ScalarType::Real => format!(
            "(CASE WHEN {ty} IN ('INTEGER', 'UNSIGNED INTEGER', {is_real}) THEN {real} \
             WHEN {ty} = 'STRING' THEN CASE WHEN {exact} THEN \
             CASE WHEN ABS(CAST({text} AS DOUBLE)) < 1.7976931348623157e308 THEN CAST({text} AS DOUBLE) ELSE {fail} END \
             WHEN {loose} OR {not_finite} THEN {fail} END WHEN {ty} = 'BOOLEAN' THEN {fail} END)",
            exact = matches(NUMBER),
            loose = matches(LOOSE_NUMBER),
            not_finite = matches(NOT_FINITE),
        ),
        _ if only_bool => format!(
            "(CASE WHEN {ty} = 'BOOLEAN' THEN {{x}} = CAST('true' AS JSON) \
             WHEN {ty} IN ('INTEGER', 'UNSIGNED INTEGER', {is_real}) THEN {fail} \
             WHEN {ty} = 'STRING' THEN CASE WHEN {loose} OR {loose_bool} THEN {fail} END END)",
            loose = matches(LOOSE_NUMBER),
            loose_bool = matches(LOOSE_BOOL),
        ),
        _ => format!(
            "(CASE WHEN {ty} = 'BOOLEAN' THEN {{x}} = CAST('true' AS JSON) \
             WHEN {ty} IN ('INTEGER', 'UNSIGNED INTEGER') THEN {real} <> 0 \
             WHEN {ty} IN ({is_real}) THEN CASE WHEN {real} = FLOOR({real}) THEN {real} <> 0 ELSE {fail} END \
             WHEN {ty} = 'STRING' THEN CASE WHEN {text} IN ('true', 'false') THEN {text} = 'true' \
             WHEN {loose} OR {loose_bool} THEN {fail} END END)",
            loose = matches(LOOSE_NUMBER),
            loose_bool = matches(LOOSE_BOOL),
        ),
    }
}

/// SQLite has no regular expressions. Instead, its JSON reader checks numbers. The added `1` allows
/// zeros at the start, and does not change whether the rest is valid.
fn sqlite(to: ScalarType, only_bool: bool) -> String {
    let ty = "json_type({x})";
    let value = "({x} ->> '$')";
    let fail = super::sqlite::FAIL;
    let trimmed = format!("trim({value}, char(32, 9, 10, 11, 12, 13))");
    let unsigned = format!("(CASE WHEN {trimmed} GLOB '[+-]*' THEN substr({trimmed}, 2) ELSE {trimmed} END)");
    let loose = format!(
        "({unsigned} GLOB '[0-9]*' AND json_valid('1' || {unsigned}) \
         OR {unsigned} GLOB '[0-9]*.' AND json_valid('1' || {unsigned} || '0') \
         OR {unsigned} GLOB '.[0-9]*' AND json_valid('1' || {unsigned}) \
         OR {unsigned} GLOB '0[xX][0-9a-fA-F]*' AND substr({unsigned}, 3) NOT GLOB '*[^0-9a-fA-F]*')"
    );
    let digits = format!("(CASE WHEN {value} GLOB '-*' THEN substr({value}, 2) ELSE {value} END)");
    // Beyond 64 bits, adding zero gives a real.
    let long = format!("CASE typeof({value} + 0) WHEN 'integer' THEN {value} + 0 END");
    match to {
        ScalarType::String => format!(
            "(CASE coalesce({ty}, 'null') WHEN 'null' THEN '' WHEN 'text' THEN {value} WHEN 'true' THEN 'true' \
             WHEN 'false' THEN 'false' \
             WHEN 'integer' THEN CASE typeof({value}) WHEN 'integer' THEN CAST({value} AS TEXT) ELSE {fail} END \
             WHEN 'real' THEN CASE \
             WHEN abs({value}) <= {EXACT} AND {value} = CAST({value} AS INTEGER) \
             THEN CAST(CAST({value} AS INTEGER) AS TEXT) \
             WHEN abs({value}) BETWEEN 0.0001 AND 100000000000000 \
             AND CAST(printf('%.15g', {value}) AS REAL) = {value} THEN printf('%.15g', {value}) \
             ELSE {fail} END ELSE {fail} END)"
        ),
        ScalarType::Long => format!(
            "(CASE {ty} WHEN 'integer' THEN {long} WHEN 'real' THEN CASE WHEN abs({value}) >= 9.3e18 THEN NULL \
             WHEN abs({value}) <= {EXACT} AND {value} = CAST({value} AS INTEGER) THEN CAST({value} AS INTEGER) \
             ELSE {fail} END WHEN 'text' THEN CASE WHEN {digits} <> '' AND {digits} NOT GLOB '*[^0-9]*' THEN {long} \
             WHEN {loose} THEN {fail} END WHEN 'true' THEN {fail} WHEN 'false' THEN {fail} END)"
        ),
        ScalarType::Real => format!(
            "(CASE {ty} WHEN 'integer' THEN CAST({value} AS REAL) \
             WHEN 'real' THEN CASE WHEN abs({value}) <= 1.7976931348623157e308 THEN {value} END \
             WHEN 'text' THEN CASE WHEN {digits} GLOB '[0-9]*[0-9]' AND json_valid('1' || {digits}) \
             OR {digits} GLOB '[0-9]' THEN \
             CASE WHEN abs(CAST({value} AS REAL)) <= 1.7976931348623157e308 THEN CAST({value} AS REAL) ELSE {fail} END \
             WHEN {loose} OR lower({unsigned}) IN ('nan', 'inf', 'infinity') THEN {fail} END \
             WHEN 'true' THEN {fail} WHEN 'false' THEN {fail} END)"
        ),
        _ if only_bool => format!(
            "(CASE {ty} WHEN 'true' THEN 1 WHEN 'false' THEN 0 WHEN 'integer' THEN {fail} WHEN 'real' THEN {fail} \
             WHEN 'text' THEN CASE WHEN {loose} OR lower({trimmed}) IN ('true', 'false') THEN {fail} END END)"
        ),
        _ => format!(
            "(CASE {ty} WHEN 'true' THEN 1 WHEN 'false' THEN 0 WHEN 'integer' THEN {value} <> 0 \
             WHEN 'real' THEN CASE WHEN abs({value}) >= 9.3e18 OR {value} = CAST({value} AS INTEGER) THEN {value} <> 0 \
             ELSE {fail} END WHEN 'text' THEN CASE {value} WHEN 'true' THEN 1 WHEN 'false' THEN 0 ELSE \
             CASE WHEN {loose} OR lower({trimmed}) IN ('true', 'false') THEN {fail} END END END)"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cost_of_a_conversion_covers_every_copy() {
        for dialect in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite] {
            for to in [ScalarType::String, ScalarType::Long, ScalarType::Real, ScalarType::Bool] {
                let sql = format!("{}{}", conversion(dialect, to), scalar(dialect, to).replace("{x}", ""));
                assert!(!sql.contains('?'), "a driver could mistake this for a parameter: {sql}");
                let copies = sql.matches("{x}").count() as u64;
                assert!(copies <= CONVERT_COPIES, "{dialect:?} {to}: {copies}");
            }
        }
    }
}
