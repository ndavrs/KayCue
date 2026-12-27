//! Exposes the KayCue core to other languages as a WebAssembly module.
//!
//! `PROTOCOL.md` describes the functions and messages, and `cases.json` tests them. Keep both
//! up to date, because every language wrapper relies on them.

use std::cell::RefCell;

use kaycue::{
    byte_offset, utf16_offset, AccessPolicy, Column, CompletionKind, Diagnostic, Dialect, ResultColumn, RowFilter,
    ScalarType, Schema, Span, Storage, Table, TimeUnit, Translator, Value,
};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value as Json};

#[derive(Default)]
struct State {
    buffer: Vec<u8>,
    schema: Schema,
    /// The column types again, because the core does not expose them.
    tables: Vec<TableConfig>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Makes room for a request of `len` bytes and returns its address.
#[no_mangle]
pub extern "C" fn kaycue_reserve(len: usize) -> *mut u8 {
    STATE.with_borrow_mut(|state| {
        state.buffer = vec![0; len];
        state.buffer.as_mut_ptr()
    })
}

/// Handles the request in the buffer and returns the length of the response.
#[no_mangle]
pub extern "C" fn kaycue_call() -> usize {
    STATE.with_borrow_mut(|state| {
        let request = std::mem::take(&mut state.buffer);
        let response = handle(state, &request).unwrap_or_else(|message| json!({ "configError": message }));
        state.buffer = response.to_string().into_bytes();
        state.buffer.len()
    })
}

/// Returns the address of the response.
#[no_mangle]
pub extern "C" fn kaycue_response() -> *const u8 {
    STATE.with_borrow(|state| state.buffer.as_ptr())
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Request {
    SetSchema {
        tables: Vec<TableConfig>,
    },
    CheckAccess {
        access: Vec<Access>,
    },
    Compile {
        access: Vec<Access>,
        #[serde(deserialize_with = "required")]
        max_rows: Option<u32>,
        query: String,
        dialect: String,
    },
    Check {
        access: Vec<Access>,
        query: String,
    },
    Complete {
        access: Vec<Access>,
        query: String,
        offset: usize,
    },
    Hover {
        access: Vec<Access>,
        query: String,
        offset: usize,
    },
    SessionSetup {
        dialect: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableConfig {
    name: String,
    source: Vec<String>,
    /// A list, because the column order matters.
    columns: Vec<ColumnConfig>,
    /// If a wrapper sends null, it lost a value, so this is an error.
    #[serde(default, deserialize_with = "not_null")]
    key: Option<String>,
}

/// A name and a type, and options if the column has any.
#[derive(Deserialize)]
#[serde(untagged)]
enum ColumnConfig {
    Plain(String, String),
    /// `build_schema` checks the options, because its errors can name the column.
    WithOptions(String, String, serde_json::Map<String, Json>),
}

impl ColumnConfig {
    fn name(&self) -> &str {
        let (Self::Plain(name, _) | Self::WithOptions(name, ..)) = self;
        name
    }

    fn type_name(&self) -> &str {
        let (Self::Plain(_, ty) | Self::WithOptions(_, ty, _)) = self;
        ty
    }

    fn build(&self, ty: ScalarType) -> Result<Column, String> {
        let mut column = Column::new(self.name(), ty);
        let Self::WithOptions(_, _, options) = self else { return Ok(column) };
        if options.is_empty() {
            return Err("The options are empty.".into());
        }
        if options.contains_key("unit") && options.contains_key("storage") {
            return Err("Use only one of the options 'unit' and 'storage'.".into());
        }
        for (option, value) in options {
            column = match option.as_str() {
                "unit" => column.stored_as(Storage::Integer(match value.as_str() {
                    Some("seconds") => TimeUnit::Seconds,
                    Some("milliseconds") => TimeUnit::Milliseconds,
                    Some("microseconds") => TimeUnit::Microseconds,
                    _ => return Err("The unit must be 'seconds', 'milliseconds', or 'microseconds'.".into()),
                })),
                "storage" => match value.as_str() {
                    Some("text") => column.stored_as(Storage::Text),
                    _ => return Err("The storage must be 'text'.".into()),
                },
                "source" => column.source(value.as_str().ok_or("The source must be a string.")?),
                "paths" => {
                    let paths: Vec<(String, String)> = serde_json::from_value(value.clone())
                        .map_err(|_| "The paths must be a list of [path, type] pairs.")?;
                    for (path, ty) in paths {
                        let ty = parse_type(&ty)
                            .ok_or_else(|| format!("The path '{path}' has the unknown type '{ty}'. {TYPES}"))?;
                        column = column.known_path(path, ty);
                    }
                    column
                }
                _ => {
                    return Err(format!(
                        "The option '{option}' is unknown. Use 'unit', 'storage', 'source', or 'paths'."
                    ))
                }
            };
        }
        Ok(column)
    }
}

/// Reads an optional value whose field must be present, even if it is null. A wrapper that
/// forgets a limit then gets an error, and not an unlimited query.
fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

/// Reads a value that can be left out, but not be null.
fn not_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// What the user may read in one table.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    table: String,
    rows: Rows,
    hide: Vec<String>,
}

/// Allowing every row must be explicit, so that a wrapper cannot do it by leaving something out.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Rows {
    All,
    Where(Vec<Filter>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    column: String,
    test: Test,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Test {
    Equals(WireValue),
    In(Vec<WireValue>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum WireValue {
    Bool(bool),
    Number(f64),
    /// A decimal integer, because JSON numbers in JavaScript lose precision after 2^53.
    BigInt(String),
    String(String),
}

const TYPES: &str = "Use bool, long, real, string, datetime, timespan, or dynamic.";

fn parse_type(name: &str) -> Option<ScalarType> {
    Some(match name {
        "bool" => ScalarType::Bool,
        "long" => ScalarType::Long,
        "real" => ScalarType::Real,
        "string" => ScalarType::String,
        "datetime" => ScalarType::DateTime,
        "timespan" => ScalarType::Timespan,
        "dynamic" => ScalarType::Dynamic,
        _ => return None,
    })
}

fn parse_dialect(name: &str) -> Result<Dialect, String> {
    match name {
        "postgres" => Ok(Dialect::Postgres),
        "mysql" => Ok(Dialect::MySql),
        "sqlite" => Ok(Dialect::Sqlite),
        _ => Err(format!("Unknown dialect '{name}'. Use 'postgres', 'mysql', or 'sqlite'.")),
    }
}

fn build_schema(tables: &[TableConfig]) -> Result<Schema, String> {
    let mut built = Vec::new();
    for config in tables {
        let mut table = Table::new(&config.name).source(&config.source);
        for column in &config.columns {
            let (name, ty) = (column.name(), column.type_name());
            let ty = parse_type(ty).ok_or_else(|| {
                format!("Table '{}': Column '{name}' has the unknown type '{ty}'. {TYPES}", config.name)
            })?;
            let built = column.build(ty).map_err(|e| format!("Table '{}': Column '{name}': {e}", config.name))?;
            table = table.add(built);
        }
        if let Some(key) = &config.key {
            table = table.key(key);
        }
        built.push(table);
    }
    Schema::new(built).map_err(|e| e.to_string())
}

impl State {
    fn column_type(&self, table: &str, column: &str) -> Option<ScalarType> {
        let table = self.tables.iter().find(|t| t.name == table)?;
        parse_type(table.columns.iter().find(|c| c.name() == column)?.type_name())
    }

    fn policy(&self, access: Vec<Access>) -> Result<AccessPolicy, String> {
        let mut policy = AccessPolicy::new();
        for rule in access {
            let filters = match rule.rows {
                Rows::All => Vec::new(),
                Rows::Where(filters) if filters.is_empty() => {
                    return Err(format!("The access rule for '{}' has no conditions.", rule.table));
                }
                Rows::Where(filters) => filters,
            };
            policy = policy.allow_all_rows(&rule.table);
            for Filter { column, test } in filters {
                let ty = self.column_type(&rule.table, &column);
                let convert = |value| {
                    core_value(value, ty).ok_or_else(|| {
                        format!("The value for '{column}' in '{}' does not fit the column's type.", rule.table)
                    })
                };
                let filter = match test {
                    Test::Equals(value) => RowFilter::equals(&column, convert(value)?),
                    Test::In(values) => {
                        RowFilter::is_in(&column, values.into_iter().map(convert).collect::<Result<Vec<_>, _>>()?)
                    }
                };
                policy = policy.allow_rows(&rule.table, filter);
            }
            for column in rule.hide {
                policy = policy.hide_column(&rule.table, column);
            }
        }
        Ok(policy)
    }
}

/// JavaScript has one number type, so the column decides what a number means. A `bigInt` also works
/// for a `real` column, because languages with integers send every whole number that way. For an unknown
/// column, any value will do, because the core reports the column.
fn core_value(value: WireValue, ty: Option<ScalarType>) -> Option<Value> {
    // The largest integer that a JavaScript number always represents exactly.
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    Some(match value {
        WireValue::Bool(v) => Value::Bool(v),
        WireValue::String(v) => Value::String(v),
        WireValue::BigInt(v) => {
            let v: i64 = v.parse().ok()?;
            match ty {
                Some(ScalarType::Real) if v.unsigned_abs() <= MAX_SAFE as u64 => Value::Real(v as f64),
                Some(ScalarType::Real) => return None,
                _ => Value::Long(v),
            }
        }
        WireValue::Number(v) if ty == Some(ScalarType::Real) => Value::Real(v),
        WireValue::Number(v) if v.fract() == 0.0 && v.abs() <= MAX_SAFE => Value::Long(v as i64),
        WireValue::Number(_) => return None,
    })
}

fn handle(state: &mut State, request: &[u8]) -> Result<Json, String> {
    let request: Request = serde_json::from_slice(request).map_err(|e| format!("Invalid request: {e}"))?;
    match request {
        Request::SetSchema { tables } => {
            state.schema = build_schema(&tables)?;
            state.tables = tables;
            Ok(json!({}))
        }
        Request::SessionSetup { dialect } => Ok(json!({ "sql": parse_dialect(&dialect)?.session_setup() })),
        Request::CheckAccess { access } => with_translator(state, access, |_| json!({})),
        Request::Compile { access, max_rows, query, dialect } => {
            let dialect = parse_dialect(&dialect)?;
            with_translator(state, access, |mut translator| {
                if let Some(rows) = max_rows {
                    translator = translator.max_rows(rows);
                }
                let column = |c: &ResultColumn| json!({ "name": c.name, "type": c.ty.as_str() });
                match translator.compile(&query, dialect) {
                    Ok(out) => json!({
                        "sql": out.sql,
                        "params": out.params.iter().map(param).collect::<Vec<_>>(),
                        "columns": out.columns.iter().map(column).collect::<Vec<_>>(),
                        "key": out.key.as_ref().map(column),
                    }),
                    Err(errors) => json!({ "diagnostics": diagnostics(&query, &errors) }),
                }
            })
        }
        Request::Check { access, query } => with_translator(
            state,
            access,
            |translator| json!({ "diagnostics": diagnostics(&query, &translator.check(&query)) }),
        ),
        Request::Complete { access, query, offset } => with_translator(state, access, |translator| {
            let found = translator.complete(&query, byte_offset(&query, offset));
            let items: Vec<_> = found
                .items
                .into_iter()
                .map(|i| {
                    json!({
                        "label": i.label,
                        "insertText": i.insert_text,
                        "kind": completion_kind(i.kind),
                        "detail": i.detail,
                        "documentation": i.documentation,
                    })
                })
                .collect();
            json!({ "replace": span(&query, found.replace), "items": items })
        }),
        Request::Hover { access, query, offset } => with_translator(state, access, |translator| {
            let found = translator.hover(&query, byte_offset(&query, offset));
            json!({ "hover": found.map(|h| {
                json!({ "span": span(&query, h.span), "title": h.title, "documentation": h.documentation })
            }) })
        }),
    }
}

fn with_translator(state: &State, access: Vec<Access>, f: impl FnOnce(Translator<'_>) -> Json) -> Result<Json, String> {
    let policy = state.policy(access)?;
    Ok(f(Translator::new(&state.schema, &policy).map_err(|e| e.to_string())?))
}

fn span(query: &str, span: Span) -> Json {
    json!({ "start": utf16_offset(query, span.start), "end": utf16_offset(query, span.end) })
}

/// A query can have an error at every character, so this must not read the whole query for each one.
fn diagnostics(query: &str, found: &[Diagnostic]) -> Vec<Json> {
    // The last position in bytes and in UTF-16 units. Most errors are in order, so the next
    // position is usually a short distance after it.
    let mut last = (0, 0);
    let mut offset = |byte: usize| {
        if byte < last.0 {
            last = (0, 0);
        }
        last = (byte, last.1 + utf16_offset(&query[last.0..], byte - last.0));
        last.1
    };
    found
        .iter()
        .map(|d| {
            let span = json!({ "start": offset(d.span.start), "end": offset(d.span.end) });
            json!({ "code": d.code.as_str(), "message": d.message, "span": span })
        })
        .collect()
}

/// Integers become text, and JavaScript turns them into BigInt values.
fn param(value: &Value) -> Json {
    match value {
        Value::Bool(v) => json!(v),
        Value::Long(v) => json!({ "bigInt": v.to_string() }),
        Value::Real(v) => json!(v),
        Value::String(v) => json!(v),
    }
}

fn completion_kind(kind: CompletionKind) -> &'static str {
    match kind {
        CompletionKind::Table => "table",
        CompletionKind::Column => "column",
        CompletionKind::Operator => "operator",
        CompletionKind::Function => "function",
        CompletionKind::Aggregate => "aggregate",
        _ => "keyword",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every language wrapper runs the same file through its public API.
    ///
    /// After an intended change, run this with UPDATE_GOLDEN=1 and review the difference.
    #[test]
    fn shared_cases() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/cases.json");
        let mut file: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let schema = json!({ "method": "setSchema", "tables": file["tables"] }).to_string();
        let update = std::env::var_os("UPDATE_GOLDEN").is_some();
        for case in file["cases"].as_array_mut().unwrap() {
            let mut state = State::default();
            handle(&mut state, schema.as_bytes()).unwrap();
            let response = handle(&mut state, case["request"].to_string().as_bytes())
                .unwrap_or_else(|message| json!({ "configError": message }));
            if update {
                case["response"] = response;
            } else {
                assert_eq!(response, case["response"], "{}", case["name"]);
            }
        }
        if update {
            std::fs::write(path, serde_json::to_string_pretty(&file).unwrap() + "\n").unwrap();
        }
    }

    /// A wrapper that builds a message wrongly must get an error, and never more access.
    #[test]
    fn incomplete_messages_are_rejected() {
        let schema = r#"{"method":"setSchema","tables":[{"name":"T","source":["T"],"columns":[["a","long"]]}]}"#;
        let valid = r#"{"table":"T","rows":"all","hide":[]}"#;
        let compile = |access: &str, rest: &str| {
            let mut state = State::default();
            handle(&mut state, schema.as_bytes()).unwrap();
            let request = format!(r#"{{"method":"compile","query":"T","dialect":"sqlite","access":[{access}]{rest}}}"#);
            handle(&mut state, request.as_bytes())
        };
        assert!(compile(valid, r#","maxRows":null"#).is_ok());
        assert!(compile(valid, "").is_err(), "no maxRows");
        assert!(compile(valid, r#","maxRows":null,"maxRow":5"#).is_err(), "unknown field");
        for access in [
            r#"{"table":"T","hide":[]}"#,
            r#"{"table":"T","rows":null,"hide":[]}"#,
            r#"{"table":"T","rows":"All","hide":[]}"#,
            r#"{"table":"T","rows":{"where":[]},"hide":[]}"#,
            r#"{"table":"T","rows":{"where":null},"hide":[]}"#,
            r#"{"table":"T","rows":{"where":[{"column":"a"}]},"hide":[]}"#,
            r#"{"table":"T","rows":{"where":[{"column":"a","test":null}]},"hide":[]}"#,
            r#"{"table":"T","rows":{"where":[{"column":"a","test":{"equals":null}}]},"hide":[]}"#,
            r#"{"table":"T","rows":{"where":[{"column":"a","test":{"in":[null]}}]},"hide":[]}"#,
            r#"{"table":"T","rows":"all"}"#,
            r#"{"table":"T","rows":"all","hide":[],"where":[]}"#,
        ] {
            assert!(compile(access, r#","maxRows":null"#).is_err(), "{access}");
        }
        assert!(handle(&mut State::default(), b"").is_err());
    }

    /// An option that the core ignored would make it read the wrong data.
    #[test]
    fn column_options_are_exact() {
        let set = |column: &str| {
            let tables = format!(r#"[{{"name":"T","source":["T"],"columns":[{column}]}}]"#);
            handle(&mut State::default(), format!(r#"{{"method":"setSchema","tables":{tables}}}"#).as_bytes())
        };
        for unit in ["seconds", "milliseconds", "microseconds"] {
            for ty in ["datetime", "timespan"] {
                assert!(set(&format!(r#"["a","{ty}",{{"unit":"{unit}"}}]"#)).is_ok(), "{ty} {unit}");
            }
        }
        assert!(set(r#"["a","bool",{"storage":"text"}]"#).is_ok());
        for column in [
            r#"["a","bool",{"storage":"Text"}]"#,
            r#"["a","bool",{"storage":null}]"#,
            r#"["a","string",{"storage":"text"}]"#,
            r#"["a","datetime",{"storage":"text"}]"#,
            r#"["a","datetime",{"storage":"text","unit":"seconds"}]"#,
            r#"["a"]"#,
            r#"["a","datetime",null]"#,
            r#"["a","datetime","seconds"]"#,
            r#"["a","datetime",["seconds"]]"#,
            r#"["a","datetime",{}]"#,
            r#"["a","datetime",{"unit":null}]"#,
            r#"["a","datetime",{"unit":1000}]"#,
            r#"["a","datetime",{"unit":"Seconds"}]"#,
            r#"["a","datetime",{"Unit":"seconds"}]"#,
            r#"["a","datetime",{"unit":"seconds"},{}]"#,
            r#"["a","long",{"unit":"seconds"}]"#,
            r#"["a","long",{"source":null}]"#,
            r#"["a","long",{"source":["b"]}]"#,
            r#"["a","long",{"source":""}]"#,
            r#"["a","long",{"source":"b\u0000"}]"#,
            r#"["a","long",{"source":"b","unit":null}]"#,
            r#"["a","long",{"source":"b"}],["b","long"]"#,
            r#"["a","long",{"paths":[["b","long"]]}]"#,
            r#"["a","dynamic",{"paths":null}]"#,
            r#"["a","dynamic",{"paths":{"b":"long"}}]"#,
            r#"["a","dynamic",{"paths":[["b"]]}]"#,
            r#"["a","dynamic",{"paths":[["b","int"]]}]"#,
            r#"["a","dynamic",{"paths":[["","long"]]}]"#,
            r#"["a","dynamic",{"paths":[["b c","long"]]}]"#,
            r#"["a","dynamic",{"paths":[["b[0]","long"],["b[-1]","long"]]}]"#,
        ] {
            assert!(set(column).is_err(), "{column}");
        }
    }

    #[test]
    fn keys_are_exact() {
        let set = |key: &str| {
            let table = format!(r#"{{"name":"T","source":["T"],"columns":[["a","long"],["j","dynamic"]]{key}}}"#);
            let request = format!(r#"{{"method":"setSchema","tables":[{table}]}}"#);
            handle(&mut State::default(), request.as_bytes())
        };
        assert!(set("").is_ok());
        assert!(set(r#","key":"a""#).is_ok());
        for key in [r#""b""#, r#""A""#, r#""""#, r#""j""#, "null", r#"["a"]"#] {
            assert!(set(&format!(r#","key":{key}"#)).is_err(), "{key}");
        }
    }

    #[test]
    fn many_errors_keep_correct_positions() {
        let query = "é😀$ ".repeat(8_000);
        let errors = kaycue::Translator::new(&Schema::default(), &AccessPolicy::new()).unwrap().check(&query);
        assert!(errors.len() > 8_000);
        for (found, error) in diagnostics(&query, &errors).iter().zip(&errors).step_by(501) {
            assert_eq!(found["span"], span(&query, error.span));
        }
    }

    /// A filter that compares with a slightly different number would match the wrong rows.
    #[test]
    fn filter_values_for_real_columns_are_exact() {
        let mut state = State::default();
        let schema = r#"{"method":"setSchema","tables":[{"name":"T","source":["T"],"columns":[["a","real"]]}]}"#;
        handle(&mut state, schema.as_bytes()).unwrap();
        let mut param = |value: &str| {
            let request = format!(
                r#"{{"method":"compile","query":"T","dialect":"postgres","maxRows":null,"access":[
                    {{"table":"T","rows":{{"where":[{{"column":"a","test":{{"equals":{value}}}}}]}},"hide":[]}}]}}"#
            );
            handle(&mut state, request.as_bytes()).map(|response| response["params"][0].to_string())
        };
        for number in ["-943.3050469559873", "908.1265762951815", "0.1", "1e+300"] {
            assert_eq!(param(&format!(r#"{{"number":{number}}}"#)).unwrap(), number);
        }
        // Languages with an integer type send whole numbers as `bigInt`.
        assert_eq!(param(r#"{"bigInt":"3"}"#).unwrap(), "3.0");
        assert_eq!(param(r#"{"bigInt":"-9007199254740991"}"#).unwrap(), "-9007199254740991.0");
        assert!(param(r#"{"bigInt":"9007199254740993"}"#).is_err(), "a real cannot hold this integer");
    }
}
