//! Dynamic values on Postgres, MySQL, and SQLite.

mod common;

use common::*;
use kaycue::{AccessPolicy, Dialect, ScalarType, Schema, Table, Translator};

const TABLE: &str = "kaycue_test_json";

fn schema() -> Schema {
    Schema::new([Table::new("J")
        .source([TABLE])
        .column("id", ScalarType::Long)
        .column("j", ScalarType::Dynamic)
        .column("k", ScalarType::Dynamic)])
    .unwrap()
}

/// `j` is `jsonb` on Postgres, and `k` is `json`.
fn connect_with(rows: &[&str]) -> Databases {
    let mut db = connect();
    db.postgres.batch_execute(&format!("CREATE TEMPORARY TABLE {TABLE} (id int, j jsonb, k json)")).unwrap();
    db.mysql_execute(&format!("CREATE TEMPORARY TABLE {TABLE} (id int, j json, k json)"));
    db.sqlite.execute_batch(&format!("CREATE TABLE {TABLE} (id int, j text, k text)")).unwrap();
    replace_rows(&mut db, rows);
    db
}

fn replace_rows(db: &mut Databases, rows: &[&str]) {
    db.execute(&format!("DELETE FROM {TABLE}"));
    for (id, json) in rows.iter().enumerate() {
        let id = id + 1;
        let json = json.replace('\'', "''");
        let insert = |json: &str| format!("INSERT INTO {TABLE} VALUES ({id}, '{json}', '{json}')");
        db.postgres.batch_execute(&insert(&json)).unwrap();
        db.mysql_execute(&insert(&json.replace('\\', "\\\\")));
        db.sqlite.execute_batch(&insert(&json)).unwrap();
    }
}

/// Compares one query on every database. `None` means that each database must report an error.
#[track_caller]
fn check(db: &mut Databases, query: &str, expected: Option<&str>) -> Vec<String> {
    let (schema, policy) = (schema(), AccessPolicy::new().allow_all_rows("J"));
    let translator = Translator::new(&schema, &policy).unwrap();
    let compile = |d| translator.compile(query, d).unwrap_or_else(|e| panic!("{query}: {e:?}"));
    let (pg, my, lite) = (compile(Dialect::Postgres), compile(Dialect::MySql), compile(Dialect::Sqlite));
    let mut failures = Vec::new();
    for (name, result) in [("postgres", db.postgres(&pg)), ("mysql", db.mysql(&my)), ("sqlite", db.sqlite(&lite))] {
        let matches = match (&result, expected) {
            (Ok(rows), Some(expected)) => rows.join("; ") == expected,
            (Err(error), None) => {
                error.contains("KayCue cannot convert") || error.contains("out of range") || error == "integer overflow"
            }
            _ => false,
        };
        if !matches {
            failures.push(format!("{query} on {name}: expected {expected:?}, got {result:?}"));
        }
    }
    failures
}

/// Each JSON value with its `string`, `long`, `real`, and `bool`. `!` means that the query fails.
const CONVERSIONS: &[(&str, &str, &str, &str, &str)] = &[
    ("null", "''", "null", "null", "null"),
    ("true", "'true'", "!", "!", "true"),
    ("false", "'false'", "!", "!", "false"),
    ("0", "'0'", "0", "0", "false"),
    ("-0", "'0'", "0", "0", "false"),
    ("5", "'5'", "5", "5", "true"),
    ("-123", "'-123'", "-123", "-123", "true"),
    ("9007199254740993", "'9007199254740993'", "9007199254740993", "9007199254740992", "true"),
    ("9223372036854775807", "'9223372036854775807'", "9223372036854775807", "9223372036854776000", "true"),
    ("-9223372036854775808", "'-9223372036854775808'", "-9223372036854775808", "-9223372036854776000", "true"),
    // These do not fit in 64 bits.
    ("9223372036854775808", "!", "null", "9223372036854776000", "true"),
    ("100000000000000000000", "!", "null", "100000000000000000000", "true"),
    // A whole number counts as an integer, however it is written.
    ("118.0", "'118'", "118", "118", "true"),
    ("1e3", "'1000'", "1000", "1000", "true"),
    ("0.0", "'0'", "0", "0", "false"),
    ("1.5", "'1.5'", "!", "1.5", "!"),
    ("-0.25", "'-0.25'", "!", "-0.25", "!"),
    ("1.10", "'1.1'", "!", "1.1", "!"),
    ("0.0001", "'0.0001'", "!", "0.0001", "!"),
    ("0.00001", "!", "!", "0.00001", "!"),
    ("123456789.012345", "'123456789.012345'", "!", "123456789.012345", "!"),
    ("0.30000000000000004", "!", "!", "0.30000000000000004", "!"),
    (r#""""#, "''", "null", "null", "null"),
    (r#""x""#, "'x'", "null", "null", "null"),
    (r#""it's \"q\" \\ é😀\n""#, "'it's \"q\" \\ é😀\n'", "null", "null", "null"),
    (r#""null""#, "'null'", "null", "null", "null"),
    (r#""5""#, "'5'", "5", "5", "!"),
    (r#""-5""#, "'-5'", "-5", "-5", "!"),
    (r#""007""#, "'007'", "7", "7", "!"),
    (r#""9223372036854775807""#, "'9223372036854775807'", "9223372036854775807", "9223372036854776000", "!"),
    (r#""9223372036854775808""#, "'9223372036854775808'", "null", "9223372036854776000", "!"),
    (r#""1.5""#, "'1.5'", "!", "1.5", "!"),
    (r#""1e3""#, "'1e3'", "!", "1000", "!"),
    (r#""1e999""#, "'1e999'", "!", "!", "!"),
    // Kusto's documentation does not say how these are read.
    (r#""+5""#, "'+5'", "!", "!", "!"),
    (r#"" 5""#, "' 5'", "!", "!", "!"),
    (r#""5\n""#, "'5\n'", "!", "!", "!"),
    (r#""5.""#, "'5.'", "!", "!", "!"),
    (r#"".5""#, "'.5'", "!", "!", "!"),
    (r#""0x1F""#, "'0x1F'", "!", "!", "!"),
    (r#""NaN""#, "'NaN'", "null", "!", "null"),
    (r#""-Infinity""#, "'-Infinity'", "null", "!", "null"),
    // These only look a little like numbers.
    (r#""5 5""#, "'5 5'", "null", "null", "null"),
    (r#""--5""#, "'--5'", "null", "null", "null"),
    (r#""-""#, "'-'", "null", "null", "null"),
    (r#"".""#, "'.'", "null", "null", "null"),
    (r#""1e""#, "'1e'", "null", "null", "null"),
    (r#""e5""#, "'e5'", "null", "null", "null"),
    (r#""0x""#, "'0x'", "null", "null", "null"),
    (r#""0xZZ""#, "'0xZZ'", "null", "null", "null"),
    (r#""2024-01-01""#, "'2024-01-01'", "null", "null", "null"),
    (r#""10.0.0.1""#, "'10.0.0.1'", "null", "null", "null"),
    (r#""12abc""#, "'12abc'", "null", "null", "null"),
    (r#""١٢""#, "'١٢'", "null", "null", "null"),
    (r#""true""#, "'true'", "null", "null", "true"),
    (r#""false""#, "'false'", "null", "null", "false"),
    (r#""true ""#, "'true '", "null", "null", "!"),
    (r#""True""#, "'True'", "null", "null", "!"),
    (r#""yes""#, "'yes'", "null", "null", "null"),
    ("{}", "!", "null", "null", "null"),
    ("[1]", "!", "null", "null", "null"),
];

#[test]
fn conversions() {
    let mut db = connect_with(&[]);
    let mut failures = Vec::new();
    for (json, text, long, real, boolean) in CONVERSIONS {
        let document = format!(r#"{{"v": {json}}}"#);
        replace_rows(&mut db, &[&document]);
        for (function, expected) in [("tostring", text), ("tolong", long), ("toreal", real), ("tobool", boolean)] {
            for column in ["j", "k"] {
                let query = format!("J | project x = {function}({column}.v)");
                failures.extend(check(&mut db, &query, Some(*expected).filter(|e| *e != "!")));
            }
        }
        // The same without a path.
        replace_rows(&mut db, &[json]);
        failures.extend(check(&mut db, "J | project x = tostring(j)", Some(*text).filter(|e| *e != "!")));
        failures.extend(check(&mut db, "J | project x = tolong(k)", Some(*long).filter(|e| *e != "!")));
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn paths() {
    let mut db = connect_with(&[
        r#"{"a": {"b": [10, 20, {"c": "x"}], "file-path": "p", "0": "zero", "x.y": 7, "$k": 8, "é 😀": 9, "it's": 11, "[0]": 12}, "s": "str", "n": null, "": 1}"#,
        r#"[[1, 2], [3], {"a": [5]}]"#,
        "null",
    ]);
    let mut failures = Vec::new();
    for (path, expected) in [
        (".a.b[0]", "'10'; ''; ''"),
        (".a['b'][-2]", "'20'; ''; ''"),
        (".a.b[-1].c", "'x'; ''; ''"),
        (".a.b[(-1)]['c']", "'x'; ''; ''"),
        (".a.b[3]", "''; ''; ''"),
        (".a.b[-4]", "''; ''; ''"),
        (".a.b[2147483647]", "''; ''; ''"),
        (".a.b[-2147483647]", "''; ''; ''"),
        ("['a']['file-path']", "'p'; ''; ''"),
        (".a['x.y']", "'7'; ''; ''"),
        (".a['$k']", "'8'; ''; ''"),
        (".a['é 😀']", "'9'; ''; ''"),
        (".a[\"it's\"]", "'11'; ''; ''"),
        (".a['[0]']", "'12'; ''; ''"),
        (".a['0']", "'zero'; ''; ''"),
        // An index works only on an array, and a key only on an object.
        (".a[0]", "''; ''; ''"),
        (".s[0]", "''; ''; ''"),
        (".s[-1]", "''; ''; ''"),
        (".s.x", "''; ''; ''"),
        (".a.b.c", "''; ''; ''"),
        (".a.b['0']", "''; ''; ''"),
        (".n", "''; ''; ''"),
        (".n.x", "''; ''; ''"),
        (".A.b[0]", "''; ''; ''"),
        ("[0][1]", "''; '2'; ''"),
        ("[-2][-1]", "''; '3'; ''"),
        ("[2].a[0]", "''; '5'; ''"),
        ("[1][0][0]", "''; ''; ''"),
    ] {
        for column in ["j", "k"] {
            let query = format!("J | sort by id asc | project x = tostring({column}{path})");
            failures.extend(check(&mut db, &query, Some(expected)));
        }
    }
    for (query, expected) in [
        // A computed value is also a base.
        ("J | extend a = j.a, b = j.a.b | sort by id asc | project x = tolong(b[1]), y = tolong(a.b[0])", "20 10; null null; null null"),
        ("J | extend j = iff(id == 1, j.a.b, j[0]) | sort by id asc | project x = tolong(j[0])", "10; 1; null"),
        ("J | sort by id asc | project x = tostring(coalesce(j.s, j[1][0], j.a))", "'str'; '3'; ''"),
        ("J | sort by id asc | project a = isnull(j), b = isnull(j.n), c = isnotnull(j.a), d = isempty(j.a), e = isnotempty(j.s)", "false true true false true; false true false true false; true true false true false"),
        ("J | where tostring(j.s) contains 'ST' and strlen(tostring(j.s)) == 3 | project id", "1"),
        ("J | summarize n = count() by s = tostring(j.s) | sort by s asc", "'' 2; 'str' 1"),
        ("J | summarize sum(tolong(j.a.b[0])), max(tolong(j[0][1]))", "10 2"),
    ] {
        failures.extend(check(&mut db, query, Some(expected)));
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// Operators that work without a conversion. `!` means that the query fails.
#[test]
fn implicit_conversions() {
    let mut db = connect_with(&[]);
    let mut failures = Vec::new();
    let conditions = [
        "j.v == 'ls'",
        "'ls' != k.v",
        "j.v =~ 'LS'",
        "k.v !~ 'LS'",
        "j.v in ('ls', 'x')",
        "j.v !in ('ls', 'x')",
        "k.v in~ ('LS')",
        "j.v contains 'S'",
        "k.v startswith_cs 'l'",
        "j.v !endswith 's'",
        "j.v == true",
        "false != k.v",
    ];
    // No result is null.
    for (json, expected) in [
        (
            r#""ls""#,
            ["true", "false", "true", "false", "true", "false", "true", "true", "true", "false", "false", "true"],
        ),
        (
            r#""LS""#,
            ["false", "true", "true", "false", "false", "true", "true", "true", "false", "false", "false", "true"],
        ),
        (
            r#""ls ""#,
            ["false", "true", "false", "true", "false", "true", "false", "true", "true", "true", "false", "true"],
        ),
        (
            "null",
            ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "false", "true"],
        ),
        (
            "true",
            ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "true", "true"],
        ),
        (
            "false",
            ["false", "true", "false", "true", "false", "true", "false", "true", "false", "true", "false", "false"],
        ),
        ("5", ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "!", "!"]),
        ("1.5", ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "!", "!"]),
        (r#""5""#, ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "!", "!"]),
        (r#""true""#, ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "!", "!"]),
        (
            r#""""#,
            ["false", "true", "false", "true", "false", "true", "false", "false", "false", "true", "false", "true"],
        ),
        ("{}", ["false", "true", "false", "true", "false", "true", "false", "!", "!", "!", "false", "true"]),
        (r#"["ls"]"#, ["false", "true", "false", "true", "false", "true", "false", "!", "!", "!", "false", "true"]),
    ] {
        replace_rows(&mut db, &[&format!(r#"{{"v": {json}}}"#)]);
        for (condition, expected) in conditions.iter().zip(expected) {
            let query = format!("J | project x = {condition}");
            let expected = Some(expected).filter(|e| *e != "!");
            failures.extend(check(&mut db, &query, expected));
            // A condition in `where` uses simpler SQL.
            let count = expected.map(|e| if e == "true" { "1" } else { "0" });
            failures.extend(check(&mut db, &format!("J | where {condition} | count"), count));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn empty_values() {
    let mut db = connect_with(&[r#""""#, r#"" ""#, "[]", "{}", "0", "null", r#""null""#]);
    let query = "J | sort by id asc | project a = isempty(j), b = isnotempty(k), c = isnull(j)";
    let expected = "true false false; false true false; false true false; false true false; false true false; \
                    true false true; false true false";
    let failures = check(&mut db, query, Some(expected));
    assert!(failures.is_empty(), "{failures:?}");
}

/// The databases store JSON in different forms, but the results must be the same value.
#[test]
fn results_are_equal_json() {
    let documents =
        [r#"{"b": 1, "a": [1, 2.5, "x", true, null, {"c": "é\n"}], "aa": {}}"#, "[]", r#""text""#, "12345", "true"];
    let mut db = connect_with(&documents);
    let (schema, policy) = (schema(), AccessPolicy::new().allow_all_rows("J"));
    let translator = Translator::new(&schema, &policy).unwrap();
    for column in ["j", "k"] {
        let query = format!("J | sort by id asc | project {column}");
        let run = |d| translator.compile(&query, d).unwrap();
        for rows in [
            db.postgres(&run(Dialect::Postgres)).unwrap(),
            db.mysql(&run(Dialect::MySql)).unwrap(),
            db.sqlite(&run(Dialect::Sqlite)).unwrap(),
        ] {
            let parse = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
            assert_eq!(rows.iter().map(|r| parse(r)).collect::<Vec<_>>(), documents.map(parse), "{rows:?}");
        }
    }
}

/// The largest JSON queries that KayCue accepts must also be within each database's own limits.
#[test]
fn large_json_queries_run() {
    let mut db = connect_with(&[r#"{"a": [[[[[[[[7]]]]]]]], "n": 1}"#]);
    let (schema, policy) = (schema(), AccessPolicy::new().allow_all_rows("J"));
    let translator = Translator::new(&schema, &policy).unwrap();
    let valid = |query: &String| translator.check(query).is_empty();
    let mut failures = Vec::new();
    for condition in ["tolong(j.n) == 1", "tostring(j.a[0][0][0][0][0][0][0][0]) == '7'", "isnull(j.a.b)"] {
        for separator in [" and ", " or "] {
            let query = |n: usize| format!("J | where {} | count", vec![condition; n].join(separator));
            let (mut most, mut step) = (0, 1024);
            while step > 0 {
                if valid(&query(most + step)) {
                    most += step;
                }
                step /= 2;
            }
            assert!(most > 10, "{condition}: {most}");
            failures.extend(check(&mut db, &query(most), Some("1")));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn sqlite_rejects_text_that_is_not_json() {
    let mut db = connect_with(&[]);
    let translate = |query: &str| {
        let (schema, policy) = (schema(), AccessPolicy::new().allow_all_rows("J"));
        Translator::new(&schema, &policy).unwrap().compile(query, Dialect::Sqlite).unwrap()
    };
    for value in ["abc", "", "{", "{'a': 1", "[1,]x"] {
        db.sqlite.execute(&format!("DELETE FROM {TABLE}"), []).unwrap();
        db.sqlite.execute(&format!("INSERT INTO {TABLE} VALUES (1, ?1, '1')"), [value]).unwrap();
        for query in ["J | project j", "J | project x = tolong(j.a)", "J | where isnull(j.a)"] {
            assert!(db.sqlite(&translate(query)).is_err(), "{value}: {query}");
        }
        assert_eq!(db.sqlite(&translate("J | project k")).unwrap(), ["1"]);
    }
}
