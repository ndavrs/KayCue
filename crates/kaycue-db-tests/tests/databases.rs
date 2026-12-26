//! Runs each query on Postgres, MySQL, and SQLite, and requires all of them to return the
//! expected rows. SQLite runs in memory and needs no setup.
//!
//! Set KAYCUE_POSTGRES_URL and KAYCUE_MYSQL_URL to databases that the tests can write to.

use std::time::UNIX_EPOCH;

use kaycue::{
    AccessPolicy, Column, CompiledQuery, Dialect, RowFilter, ScalarType, Schema, Storage, Table, TimeUnit, Translator,
    Value,
};
use mysql::prelude::Queryable;

const TABLE: &str = "kaycue_test_events";

/// Datetimes and timespans stored as integers. One column has only 32 bits.
const CALLS: &str = "kaycue_test_calls";
const CALLS_COLUMNS: &str = "(id int, ts bigint, started int, d bigint, us bigint)";
const CALLS_ROWS: &str = "(1, 1704067200000, 1704067200, 1500, 1500),
    (2, 1704067200001, 2147483647, 1, 1),
    (3, -1, -1, -1, -1),
    (4, NULL, NULL, NULL, NULL),
    (5, 1704070800000, 0, 0, 2)";

/// The column types and values are chosen to differ from the defaults that queries could
/// wrongly rely on: 32-bit integers, 32-bit floats, a case-insensitive collation, and nulls.
fn rows(yes: &str, no: &str, tenth: &str) -> String {
    format!(
        "(1, 1, 'Error', '2024-01-01 00:00:00', 1.5, {yes}, 2000000000, {tenth}),
         (1, 2, 'error', '2024-01-01 00:59:59.999999', -2.5, {no}, 2000000000, {tenth}),
         (1, 3, 'ERROR ', '2024-01-01 01:00:00', NULL, NULL, -7, {tenth}),
         (1, 4, '', '2024-02-29 12:00:00', 0, {yes}, 0, {tenth}),
         (1, 5, NULL, NULL, 4, {no}, NULL, NULL),
         (1, NULL, 'É_é%', '1969-12-31 23:59:59', 4, {yes}, 7, {tenth}),
         (2, 6, 'other tenant', '2024-01-01 00:00:00', 100, {yes}, 1, {tenth})"
    )
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("Set {name} to run the database tests. See CLAUDE.md."))
}

struct Databases {
    postgres: postgres::Client,
    mysql: mysql::Conn,
    sqlite: rusqlite::Connection,
}

fn connect() -> Databases {
    let mut postgres = postgres::Client::connect(&env("KAYCUE_POSTGRES_URL"), postgres::NoTls).unwrap();
    let mut mysql = mysql::Conn::new(mysql::Opts::from_url(&env("KAYCUE_MYSQL_URL")).unwrap()).unwrap();
    // Start from a time zone other than UTC, to prove that `session_setup` is enough.
    postgres.batch_execute("SET TIME ZONE 'Asia/Kolkata'").unwrap();
    postgres.batch_execute(Dialect::Postgres.session_setup()).unwrap();
    mysql.query_drop("SET time_zone = '+05:30'").unwrap();
    mysql.query_drop(Dialect::MySql.session_setup()).unwrap();
    // A temporary table keeps test runs independent.
    postgres
        .batch_execute(&format!(
            "CREATE TEMPORARY TABLE {TABLE} (tenant int, id int, name varchar(50), ts timestamp, v numeric(10, 2),
             ok boolean, big int, f real); INSERT INTO {TABLE} VALUES {}",
            rows("true", "false", "0.1")
        ))
        .unwrap();
    mysql
        .query_drop(format!(
            "CREATE TEMPORARY TABLE {TABLE} (tenant int, id int, name varchar(50) CHARACTER SET latin1, ts datetime(6),
             v decimal(10, 2), ok tinyint(1), big int, f float)"
        ))
        .unwrap();
    // 2 is also true, so the queries must not compare Booleans with 1.
    mysql.query_drop(format!("INSERT INTO {TABLE} VALUES {}", rows("2", "0", "0.1"))).unwrap();
    let sqlite = rusqlite::Connection::open_in_memory().unwrap();
    sqlite
        .execute_batch(&format!(
            "CREATE TABLE {TABLE} (tenant INTEGER, id INTEGER, name TEXT COLLATE NOCASE, ts TEXT, v NUMERIC,
             ok BOOLEAN, big INTEGER, f REAL);
             INSERT INTO {TABLE} VALUES {}",
            // SQLite has no 32-bit float, so this is the value that one would hold.
            rows("2", "0", "0.10000000149011612")
        ))
        .unwrap();
    let mut db = Databases { postgres, mysql, sqlite };
    db.execute(&format!("CREATE TEMPORARY TABLE {CALLS} {CALLS_COLUMNS}"));
    db.execute(&format!("INSERT INTO {CALLS} VALUES {CALLS_ROWS}"));
    db
}

fn show_real(v: f64) -> String {
    format!("{v}")
}

impl Databases {
    /// Runs a statement that is the same on every database.
    fn execute(&mut self, sql: &str) {
        self.postgres.batch_execute(sql).unwrap();
        self.mysql.query_drop(sql).unwrap();
        self.sqlite.execute_batch(sql).unwrap();
    }

    fn postgres(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        let params: Vec<&(dyn postgres::types::ToSql + Sync)> = q
            .params
            .iter()
            .map(|p| match p {
                Value::Bool(v) => v as &(dyn postgres::types::ToSql + Sync),
                Value::Long(v) => v,
                Value::Real(v) => v,
                Value::String(v) => v,
            })
            .collect();
        let rows = self.postgres.query(&q.sql, &params).map_err(|e| format!("{e:?}"))?;
        let cell = |row: &postgres::Row, i: usize| -> Option<String> {
            assert_eq!(row.columns()[i].name(), q.columns[i].name);
            match q.columns[i].ty {
                ScalarType::Bool => row.get::<_, Option<bool>>(i).map(|v| v.to_string()),
                ScalarType::Real => row.get::<_, Option<f64>>(i).map(show_real),
                ScalarType::String => row.get::<_, Option<String>>(i).map(|v| format!("'{v}'")),
                ScalarType::DateTime => {
                    row.get::<_, Option<std::time::SystemTime>>(i).map(|v| match v.duration_since(UNIX_EPOCH) {
                        Ok(d) => format!("{}us", d.as_micros()),
                        Err(e) => format!("-{}us", e.duration().as_micros()),
                    })
                }
                _ if *row.columns()[i].type_() == postgres::types::Type::INT4 => {
                    row.get::<_, Option<i32>>(i).map(|v| v.to_string())
                }
                _ => row.get::<_, Option<i64>>(i).map(|v| v.to_string()),
            }
        };
        Ok(rows
            .iter()
            .map(|r| (0..q.columns.len()).map(|i| cell(r, i).unwrap_or("null".into())).collect::<Vec<_>>().join(" "))
            .collect())
    }

    fn sqlite(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        use rusqlite::types::Value as Sql;
        let params = q.params.iter().map(|p| match p {
            Value::Bool(_) => panic!("many SQLite drivers cannot bind a Boolean"),
            Value::Long(v) => Sql::Integer(*v),
            Value::Real(v) => Sql::Real(*v),
            Value::String(v) => Sql::Text(v.clone()),
        });
        let mut statement = self.sqlite.prepare(&q.sql).map_err(|e| e.to_string())?;
        let names: Vec<_> = statement.column_names().into_iter().map(str::to_owned).collect();
        assert_eq!(names, q.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>());
        let rows = statement.query_map(rusqlite::params_from_iter(params), |row| {
            let cells = q.columns.iter().enumerate().map(|(i, column)| {
                Ok(match (row.get(i)?, column.ty) {
                    (Sql::Null, _) => "null".to_owned(),
                    (Sql::Integer(v), ScalarType::Bool) => (v != 0).to_string(),
                    (Sql::Integer(v), ScalarType::Long | ScalarType::Timespan) => v.to_string(),
                    (Sql::Real(v), ScalarType::Real) => show_real(v),
                    (Sql::Text(v), ScalarType::String) => format!("'{v}'"),
                    (Sql::Text(v), ScalarType::DateTime) => iso_to_micros(&v),
                    (value, ty) => panic!("unexpected {value:?} for {ty}"),
                })
            });
            Ok(cells.collect::<rusqlite::Result<Vec<_>>>()?.join(" "))
        });
        rows.and_then(Iterator::collect).map_err(|e| e.to_string())
    }

    fn mysql(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        let params: Vec<mysql::Value> = q
            .params
            .iter()
            .map(|p| match p {
                Value::Bool(v) => (*v).into(),
                Value::Long(v) => (*v).into(),
                Value::Real(v) => (*v).into(),
                Value::String(v) => v.into(),
            })
            .collect();
        let rows: Vec<mysql::Row> =
            self.mysql.exec(&q.sql, mysql::Params::Positional(params)).map_err(|e| e.to_string())?;
        let cell = |row: &mysql::Row, i: usize| -> String {
            assert_eq!(row.columns_ref()[i].name_str(), q.columns[i].name);
            match (&row[i], q.columns[i].ty) {
                (mysql::Value::NULL, _) => "null".into(),
                (mysql::Value::Int(v), ScalarType::Bool) => (*v != 0).to_string(),
                (mysql::Value::Int(v), ScalarType::Long | ScalarType::Timespan) => v.to_string(),
                (mysql::Value::Double(v), ScalarType::Real) => show_real(*v),
                (mysql::Value::Bytes(v), ScalarType::String) => format!("'{}'", String::from_utf8(v.clone()).unwrap()),
                (mysql::Value::Date(y, m, d, h, min, s, us), ScalarType::DateTime) => {
                    let days = days_from_civil(i64::from(*y), i64::from(*m), i64::from(*d));
                    let secs = days * 86400 + i64::from(*h) * 3600 + i64::from(*min) * 60 + i64::from(*s);
                    format!("{}us", secs * 1_000_000 + i64::from(*us))
                }
                (value, ty) => panic!("unexpected {value:?} for {ty}"),
            }
        };
        Ok(rows.iter().map(|r| (0..q.columns.len()).map(|i| cell(r, i)).collect::<Vec<_>>().join(" ")).collect())
    }
}

/// Parses exactly the form that KayCue promises for SQLite, such as `2024-01-31T10:30:00.000000Z`.
fn iso_to_micros(text: &str) -> String {
    let n = |range: std::ops::Range<usize>| text[range].parse::<i64>().unwrap();
    assert_eq!((text.len(), &text[10..11], &text[19..20], &text[26..]), (27, "T", ".", "Z"), "{text}");
    let seconds = days_from_civil(n(0..4), n(5..7), n(8..10)) * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19);
    format!("{}us", seconds * 1_000_000 + n(20..26))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + doy - 719_468
}

fn schema() -> Schema {
    Schema::new([Table::new("T")
        .source([TABLE])
        .column("tenant", ScalarType::Long)
        .column("id", ScalarType::Long)
        .column("name", ScalarType::String)
        .column("ts", ScalarType::DateTime)
        .column("v", ScalarType::Real)
        .column("ok", ScalarType::Bool)
        .column("big", ScalarType::Long)
        .column("f", ScalarType::Real)])
    .unwrap()
}

fn policy() -> AccessPolicy {
    AccessPolicy::new().allow_rows("T", RowFilter::equals("tenant", 1)).hide_column("T", "tenant")
}

fn calls_table(name: &str) -> Table {
    Table::new(name)
        .source([CALLS])
        .column("id", ScalarType::Long)
        .add(Column::new("ts", ScalarType::DateTime).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
        .add(Column::new("started", ScalarType::DateTime).stored_as(Storage::Integer(TimeUnit::Seconds)))
        .add(Column::new("d", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
        .add(Column::new("us", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Microseconds)))
}

/// Runs each query on every database. The rows are in order, and separated by `;`.
#[track_caller]
fn expect(cases: &[(&str, &str)]) {
    expect_on(&schema(), &policy(), cases);
}

/// Like [`expect`], for the table `C`, whose times are stored as integers.
#[track_caller]
fn expect_calls(cases: &[(&str, &str)]) {
    expect_on(&Schema::new([calls_table("C")]).unwrap(), &AccessPolicy::new().allow_all_rows("C"), cases);
}

#[track_caller]
fn expect_on(schema: &Schema, policy: &AccessPolicy, cases: &[(&str, &str)]) {
    let translator = Translator::new(schema, policy).unwrap();
    let mut db = connect();
    let mut failures = Vec::new();
    for (query, expected) in cases {
        let compile = |d| translator.compile(query, d).unwrap_or_else(|e| panic!("{query}: {e:?}"));
        let (pg, my, lite) = (compile(Dialect::Postgres), compile(Dialect::MySql), compile(Dialect::Sqlite));
        for (name, sql, result) in [
            ("postgres", &pg.sql, db.postgres(&pg)),
            ("mysql", &my.sql, db.mysql(&my)),
            ("sqlite", &lite.sql, db.sqlite(&lite)),
        ] {
            let actual = result.map_or_else(|e| format!("error: {e}"), |rows| rows.join("; "));
            if actual != *expected {
                failures.push(format!("{query}\n  {name}\n  expected {expected}\n  actual   {actual}\n  {sql}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// Each condition with the ids of the rows it keeps. The row without an id appears as -1.
#[track_caller]
fn expect_ids(cases: &[(&str, &str)]) {
    let cases: Vec<_> = cases
        .iter()
        .map(|(c, ids)| {
            (format!("T | where {c} | project id = coalesce(id, -1) | sort by id asc"), ids.replace(' ', "; "))
        })
        .collect();
    expect(&cases.iter().map(|(q, e)| (q.as_str(), e.as_str())).collect::<Vec<_>>());
}

#[test]
fn text_comparison() {
    expect_ids(&[
        ("name == 'error'", "2"),
        ("name == 'ERROR'", ""),
        ("name == 'ERROR '", "3"),
        ("name =~ 'eRRor'", "1 2"),
        ("name =~ name", "-1 1 2 3 4"),
        ("name !~ 'error'", "-1 3 4 5"),
        ("name != 'error'", "-1 1 3 4 5"),
        ("name in ('error', '')", "2 4"),
        ("name !in ('error', '')", "-1 1 3 5"),
        ("name in~ ('ERROR')", "1 2"),
        ("name contains 'RR'", "1 2 3"),
        ("name contains_cs 'RR'", "3"),
        ("name !contains 'rr'", "-1 4 5"),
        ("name contains ''", "-1 1 2 3 4 5"),
        ("name startswith 'E'", "1 2 3"),
        ("name startswith_cs 'E'", "1 3"),
        ("name endswith 'R'", "1 2"),
        ("name endswith_cs ' '", "3"),
        ("name endswith name", "-1 1 2 3 4 5"),
        ("'my error log' contains name and isnotempty(name)", "1 2 3"),
        // Only ASCII letters ignore case, and % and _ are ordinary characters.
        ("name =~ 'é_é%'", ""),
        ("name =~ 'É_é%'", "-1"),
        ("name contains '%'", "-1"),
        ("name contains '_'", "-1"),
        ("isempty(name)", "4 5"),
        ("isnull(name)", "5"),
        ("strlen(name) == 4", "-1"),
    ]);
}

#[test]
fn null_logic() {
    expect_ids(&[
        ("id == 1", "1"),
        ("id != 1", "-1 2 3 4 5"),
        ("not(id == 1)", "-1 2 3 4 5"),
        ("not(id != 1)", "1"),
        ("not(id == id)", ""),
        ("not(id < 3)", "3 4 5"),
        ("id in (1, 2)", "1 2"),
        ("id !in (1, 2)", "-1 3 4 5"),
        ("not(id in (1, 2))", "-1 3 4 5"),
        ("id between (2 .. 4)", "2 3 4"),
        ("id !between (2 .. 4)", "1 5"),
        ("ok", "-1 1 4"),
        ("ok == true", "-1 1 4"),
        ("not(ok)", "2 5"),
        ("ok != true", "2 3 5"),
        ("ok == (id < 3)", "1 5"),
        ("isnull(ok) or v == 4", "-1 3 5"),
        ("iff(ok, false, true)", "2 3 5"),
    ]);
    expect(&[
        ("T | where id == 3 | project a = v == 1.0, b = v == v, c = v != 1.0, d = v < 1.0, e = v in (1.0), f = v !in (1.0)", "false null true null false true"),
        ("T | where id == 3 | project a = v < 1.0 and false, b = v < 1.0 and true, c = v < 1.0 or true, d = v < 1.0 or false", "false null true null"),
    ]);
}

#[test]
fn arithmetic() {
    expect(&[
        ("T | where id == 3 | project a = big / 2, b = big % 3, c = big % -3, d = -big, e = bin(big, 5), f = big / 2.0", "-3 2 2 7 -10 -3.5"),
        ("T | where id == 4 | project a = 1 / big, b = 1 % big, c = 1.5 / v, d = 1 / 0", "null null null null"),
        // These overflow 32 bits.
        ("T | where id == 1 | project a = big + big, b = big * big, c = 3 - big * 2", "4000000000 4000000000000000000 -3999999997"),
        ("T | where id == 2 | project a = bin(v, 1), b = bin(v, 0.25), c = v * 2, d = id + 0.5", "-3 -2.5 -5 2.5"),
        // A 32-bit float is not the same number as the 64-bit literal.
        ("T | where f == 0.1 | count", "0"),
        ("T | where v == 1.5 | count", "1"),
        ("T | where id == 1 | project a = -9223372036854775808, b = 9223372036854775807, c = 1e-7", "-9223372036854775808 9223372036854775807 0.0000001"),
    ]);
}

#[test]
fn dates() {
    let us = |s: i64| format!("{}us", s * 1_000_000);
    expect(&[
        ("T | where ts == datetime(2024-01-01) | project id", "1"),
        ("T | where ts between (datetime(2024-01-01) .. 1h) | project id | sort by id asc", "1; 2; 3"),
        (
            "T | where id == 4 | project a = ts, b = ts + 1.5h, c = ts - 1d",
            &[1_709_208_000, 1_709_213_400, 1_709_121_600].map(us).join(" "),
        ),
        (
            "T | where id == 2 | project a = bin(ts, 1h), b = bin(ts, 7d)",
            &[1_704_067_200, 1_704_067_200].map(us).join(" "),
        ),
        // Bins count from 0001-01-01, also for dates before 1970.
        (
            "T | where isnull(id) | project a = bin(ts, 1d), b = bin(ts, 7d), c = ts",
            &[-86_400, -259_200, -1].map(us).join(" "),
        ),
        (
            "T | where id == 2 | project a = ts - datetime(2024-01-01), b = datetime(0001-01-01) - ts, c = 1h - 90m",
            "3599999999 -63839667599999999 -1800000000",
        ),
        ("T | where ts < now() and now() - ts > 1h and ts < ago(365d) | count", "5"),
        ("T | where id == 1 | project a = now() - ago(1h), b = now() == now()", "3600000000 true"),
    ]);
}

#[test]
fn aggregates() {
    expect(&[
        ("T | count", "6"),
        (
            "T | summarize count(), sum(id), sum(v), avg(id), dcount(name), countif(ok), min(v), max(id)",
            "6 15 7 3 5 3 -2.5 5",
        ),
        // Without groups there is always one row, even when there is no input.
        (
            "T | where false | summarize count(), sum(id), sum(v), avg(id), dcount(name), countif(ok), min(v), max(ts)",
            "0 0 0 null 0 0 null null",
        ),
        ("T | where false | summarize count() by name", ""),
        ("T | where false | count", "0"),
        // Text groups are exact, and nulls form a group.
        (
            "T | summarize n = count() by name | sort by name asc",
            "null 1; '' 1; 'ERROR ' 1; 'Error' 1; 'error' 1; 'É_é%' 1",
        ),
        ("T | summarize n = count() by hour = bin(ts, 1h) | where n > 1 | project n", "2"),
        (
            "T | summarize avg_big = sum(big) / count(), n = count() by ok | sort by ok asc",
            "null -7 1; false 1000000000 2; true 666666669 3",
        ),
        ("T | distinct ok | sort by ok asc", "null; false; true"),
        ("T | summarize by ok, again = ok | count", "3"),
        ("T | extend name = 1 | distinct name", "1"),
    ]);
}

#[test]
fn ordering() {
    expect(&[
        ("T | sort by v | project v", "4; 4; 1.5; 0; -2.5; null"),
        ("T | sort by v asc | project v", "null; -2.5; 0; 1.5; 4; 4"),
        ("T | sort by v nulls first | project v", "null; 4; 4; 1.5; 0; -2.5"),
        ("T | sort by v asc nulls last | project v", "-2.5; 0; 1.5; 4; 4; null"),
        ("T | sort by v, id | project id", "5; null; 1; 4; 2; 3"),
        // The order survives later operators, even after the sort column is gone.
        ("T | sort by id asc | take 3 | project x = 0 - id | where x < 0 | extend id = 0 | take 5", "-1 0; -2 0"),
        ("T | top 1 by strlen(name) | project name", "'ERROR '"),
        ("T | sort by name | top 2 by id asc nulls last | project id", "1; 2"),
        ("T | take 0", ""),
    ]);
}

#[test]
fn names_and_limits() {
    expect(&[(r#"T | where id == 1 | project ["a ?`\"$1"] = id, A = 1, a = 2"#, "1 1 2")]);
    expect(&[(
        r#"T | where id == 1 | extend s = "\\ ' ? 😀" | project s, n = strlen(s), c = strcat(s, '!')"#,
        r"'\ ' ? 😀' 7 '\ ' ? 😀!'",
    )]);
    // The largest accepted number of operators must fit the databases' own nesting limits.
    let long = format!("T{}", " | where id == 1".repeat(38));
    expect(&[(&format!("{long} | project id"), "1")]);
    let grows = format!("T | where id == 1{} | project id", " | extend id = id % 7".repeat(6));
    expect(&[(&grows, "1")]);
}

#[test]
fn overflow_is_an_error_and_not_a_wrong_result() {
    let (schema, policy) = (schema(), policy());
    let translator = Translator::new(&schema, &policy).unwrap();
    let mut db = connect();
    for query in [
        "T | extend x = big * 4000000000 | summarize sum(x)",
        "T | extend x = -big * 4000000000 | summarize sum(x)",
        "T | extend x = big * 9000000000",
        // Each of these uses the overflowed value in a different way.
        "T | where big * 9000000000 > 0 | count",
        "T | where id * 9223372036854775807 == 5 | count",
        "T | where (big * 9000000000) in (1, 2) | count",
        "T | where big * 9000000000 between (1 .. 2) | count",
        "T | extend x = big * 9000000000 | extend y = x % 7 | project y",
        "T | extend x = big * 9000000000 | extend y = x / 1000000000 | project y",
        "T | extend x = big * 9000000000 | project y = x * 1.0",
        "T | extend x = iff(ok, big * 9000000000, 0) | project y = bin(x, 10)",
        "T | extend x = coalesce(big * 9000000000, 1) | summarize max(x)",
        "T | extend x = big * 9000000000 | summarize dcount(x)",
        "T | extend x = big * 9000000000 | summarize avg(x)",
        "T | summarize by x = big * 9000000000 | count",
        "T | sort by big * 9000000000 | project id",
        "T | project x = -(big * 0 - 9223372036854775807 - 1)",
    ] {
        assert!(db.postgres(&translator.compile(query, Dialect::Postgres).unwrap()).is_err(), "postgres: {query}");
        assert!(db.mysql(&translator.compile(query, Dialect::MySql).unwrap()).is_err(), "mysql: {query}");
        let error = db.sqlite(&translator.compile(query, Dialect::Sqlite).unwrap()).unwrap_err();
        assert!(error.contains("integer overflow"), "sqlite: {query}: {error}");
    }
    // SQLite follows Kusto here, and the others report an error.
    let query = "T | where id == 1 | project x = v * 1e308 * 1e10";
    assert!(db.postgres(&translator.compile(query, Dialect::Postgres).unwrap()).is_err());
    assert!(db.mysql(&translator.compile(query, Dialect::MySql).unwrap()).is_err());
    assert_eq!(db.sqlite(&translator.compile(query, Dialect::Sqlite).unwrap()).unwrap(), ["inf"]);
}

#[test]
fn stored_time_columns() {
    expect_calls(&[
        (
            "C | sort by id asc | project ts, started",
            "1704067200000000us 1704067200000000us; 1704067200001000us 2147483647000000us; -1000us -1000000us; \
             null null; 1704070800000000us 0us",
        ),
        ("C | sort by id asc | project d, us", "1500000 1500; 1000 1; -1000 -1; null null; 0 2"),
        (
            "C | sort by id asc | project x = ts + d",
            "1704067201500000us; 1704067200002000us; -2000us; null; 1704070800000000us",
        ),
        ("C | sort by id asc | project x = ts - started", "0; -443416446999000; 999000; null; 1704070800000000"),
        (
            "C | sort by id asc | project x = bin(ts, 1h)",
            "1704067200000000us; 1704067200000000us; -3600000000us; null; 1704070800000000us",
        ),
        (
            "C | summarize min(ts), max(ts), min(d), max(d), count() by k = isnull(id)",
            "false -1000us 1704070800000000us -1000 1500000 5",
        ),
        ("C | sort by ts | project id", "5; 2; 1; 3; 4"),
        ("C | sort by d asc | project id", "4; 3; 5; 2; 1"),
        ("C | where isnull(ts) or isnull(d) | project id", "4"),
        ("C | where ts == ts and d == d | count", "4"),
    ]);
}

/// A stored value that cannot be converted fails only the queries that read it.
#[test]
fn unused_stored_columns_are_not_converted() {
    let schema = Schema::new([calls_table("C")]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("C");
    let translator = Translator::new(&schema, &policy).unwrap();
    let mut db = connect();
    db.execute(&format!("DELETE FROM {CALLS}"));
    db.execute(&format!("INSERT INTO {CALLS} VALUES (1, 9223372036854775807, 0, 9223372036854775807, 0)"));
    for (query, valid) in [
        ("C | take 100 | project id", true),
        ("C | sort by ts | take 1 | project id", true),
        ("C | top 1 by d | project id", true),
        ("C | where ts > datetime(2024-01-01) | take 5 | project id", true),
        ("C | extend x = ts | take 5 | project id, started", true),
        ("C | take 5 | project ts", false),
        ("C | summarize by d", false),
        ("C | summarize x = max(ts)", false),
    ] {
        let compile = |d| translator.compile(query, d).unwrap();
        let (pg, my, lite) = (compile(Dialect::Postgres), compile(Dialect::MySql), compile(Dialect::Sqlite));
        for (name, result) in [("postgres", db.postgres(&pg)), ("mysql", db.mysql(&my)), ("sqlite", db.sqlite(&lite))] {
            assert_eq!(result.is_ok(), valid, "{name}: {query}: {result:?}");
        }
    }
}

#[test]
fn renamed_columns() {
    let table = Table::new("R")
        .source([CALLS])
        // These two swap names. `secret` is hidden, and `started` has the name of the column that it hides.
        .add(Column::new("us", ScalarType::Long).source("id"))
        .add(Column::new("id", ScalarType::Timespan).source("us").stored_as(Storage::Integer(TimeUnit::Microseconds)))
        .add(
            Column::new("duration", ScalarType::Timespan)
                .source("d")
                .stored_as(Storage::Integer(TimeUnit::Milliseconds)),
        )
        .add(Column::new("secret", ScalarType::Long).source("started"))
        .add(
            Column::new("started", ScalarType::DateTime)
                .source("ts")
                .stored_as(Storage::Integer(TimeUnit::Milliseconds)),
        );
    let policy = AccessPolicy::new().allow_rows("R", RowFilter::is_in("us", [1, 2, 3])).hide_column("R", "secret");
    expect_on(
        &Schema::new([table]).unwrap(),
        &policy,
        &[
            ("R | where us == 1", "1 1500 1500000 1704067200000000us"),
            ("R | sort by us asc | project us, id", "1 1500; 2 1; 3 -1"),
            ("R | where started > datetime(2024-01-01) | project us", "2"),
            ("R | where duration >= 1ms | sort by duration | project us", "1; 2"),
            ("R | summarize sum(duration), max(us)", "1500000 3"),
        ],
    );
}

/// A 64-bit floating-point number cannot hold these timespans exactly.
#[test]
fn long_timespans_are_exact() {
    let table = Table::new("L")
        .source([CALLS])
        .column("id", ScalarType::Long)
        .add(Column::new("us", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Microseconds)));
    let (schema, policy) = (Schema::new([table]).unwrap(), AccessPolicy::new().allow_all_rows("L"));
    // All of these need more than 53 bits. The row holds one microsecond.
    expect_on(
        &schema,
        &policy,
        &[
            ("L | where id == 2 | project x = datetime(1970-01-01) + (104250d + us)", "9007200000000001us"),
            ("L | where id == 2 | project x = datetime(9999-12-31) - (3000000d + us)", "-5797785600000001us"),
            ("L | where id == 2 | project x = datetime(0001-01-01) + (3652058d + us)", "253402214400000001us"),
            ("L | where id == 2 | project x = datetime(0001-01-01) + timespan(999999.00:00:00.000001)", "24264316800000001us"),
            (
                "L | where id == 2 | project x = bin(datetime(9999-12-31T23:59:59.999999), timespan(200000.00:00:00.000001))",
                "248904403200000018us",
            ),
        ],
    );
}

#[test]
fn timespan_aggregates() {
    expect_calls(&[
        ("C | summarize sum(d), avg(d), sum(us), avg(us)", "1500000 375000 1502 375"),
        (
            "C | summarize sum(d), avg(d) by ts = bin(ts, 1h) | sort by ts asc",
            "null 0 null; -3600000000us -1000 -1000; 1704067200000000us 1501000 750500; 1704070800000000us 0 0",
        ),
        // The mean of 1 and 2 is 1.5, which is cut off toward zero.
        ("C | where id in (2, 5) | summarize a = avg(us), b = avg(-us)", "1 -1"),
        ("C | where false | summarize sum(d), avg(d)", "0 null"),
        ("C | where id == 4 | summarize sum(d), avg(d)", "0 null"),
        ("C | summarize x = avg(d) > 0.3s, y = sum(d) - avg(d)", "true 1125000"),
    ]);
    let schema = Schema::new([calls_table("C")]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("C");
    let translator = Translator::new(&schema, &policy).unwrap();
    let mut db = connect();
    // Each of these is about 94% of the largest timespan, and one more addition overflows.
    let large = format!("d{}", " + 10000000d".repeat(10));
    for query in [
        format!("C | summarize x = sum({large})"),
        format!("C | summarize x = avg({large})"),
        format!("C | where id == 1 | summarize x = sum({large} + 10000000d)"),
        format!("C | where id == 1 | summarize x = avg({large} + 10000000d)"),
        format!("C | where id == 1 | summarize x = avg({large} + 10000000d) | where x > 1s | count"),
    ] {
        let query = query.as_str();
        assert!(db.postgres(&translator.compile(query, Dialect::Postgres).unwrap()).is_err(), "postgres: {query}");
        assert!(db.mysql(&translator.compile(query, Dialect::MySql).unwrap()).is_err(), "mysql: {query}");
        let error = db.sqlite(&translator.compile(query, Dialect::Sqlite).unwrap()).unwrap_err();
        assert!(error.contains("integer overflow"), "sqlite: {query}: {error}");
    }
    // One such value alone is fine.
    expect_calls(&[(&format!("C | where id == 5 | summarize x = avg({large})"), "8640000000000000000")]);
}

#[test]
fn stored_datetimes_out_of_range_fail() {
    let schema = Schema::new([calls_table("C")]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("C");
    let translator = Translator::new(&schema, &policy).unwrap();
    let mut db = connect();
    // Every unit accepts exactly the range from 0001-01-01 to 9999-12-31T23:59:59.999999.
    let units = [
        (TimeUnit::Seconds, -62_135_596_800, 253_402_300_799),
        (TimeUnit::Milliseconds, -62_135_596_800_000, 253_402_300_799_999),
        (TimeUnit::Microseconds, -62_135_596_800_000_000, 253_402_300_799_999_999),
    ];
    for (unit, low, high) in units {
        let table = Table::new("C")
            .source([CALLS])
            .add(Column::new("ts", ScalarType::DateTime).stored_as(Storage::Integer(unit)));
        let schema = Schema::new([table]).unwrap();
        let translator = Translator::new(&schema, &policy).unwrap();
        for (value, valid) in
            [(low, true), (high, true), (low - 1, false), (high + 1, false), (i64::MIN, false), (i64::MAX, false)]
        {
            db.execute(&format!("DELETE FROM {CALLS}; INSERT INTO {CALLS} (ts) VALUES ({value})"));
            let expected = valid.then(|| vec![format!("{}us", value * unit.micros())]);
            let case = format!("{value} {unit:?}");
            assert_eq!(db.postgres(&translator.compile("C", Dialect::Postgres).unwrap()).ok(), expected, "{case}");
            assert_eq!(db.mysql(&translator.compile("C", Dialect::MySql).unwrap()).ok(), expected, "{case}");
            assert_eq!(db.sqlite(&translator.compile("C", Dialect::Sqlite).unwrap()).ok(), expected, "{case}");
        }
    }
    db.execute(&format!("DELETE FROM {CALLS}; INSERT INTO {CALLS} (d) VALUES (9223372036854775807)"));
    for query in ["C | project d", "C | where d + 1s > 1s", "C | summarize max(d)", "C | distinct d"] {
        assert!(db.postgres(&translator.compile(query, Dialect::Postgres).unwrap()).is_err(), "postgres: {query}");
        assert!(db.mysql(&translator.compile(query, Dialect::MySql).unwrap()).is_err(), "mysql: {query}");
        assert!(db.sqlite(&translator.compile(query, Dialect::Sqlite).unwrap()).is_err(), "sqlite: {query}");
    }
}

#[test]
fn sqlite_rejects_stored_values_that_are_not_integers() {
    for (ty, expected) in [(ScalarType::DateTime, "1970-01-01T00:00:00.005000Z"), (ScalarType::Timespan, "5000")] {
        let table = Table::new("D").add(Column::new("x", ty).stored_as(Storage::Integer(TimeUnit::Milliseconds)));
        let schema = Schema::new([table]).unwrap();
        let policy = AccessPolicy::new().allow_all_rows("D");
        let compiled = Translator::new(&schema, &policy).unwrap().compile("D", Dialect::Sqlite).unwrap();
        let read = |value: &str| -> Result<String, String> {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            db.execute_batch(&format!("CREATE TABLE D (x); INSERT INTO D VALUES ({value})")).unwrap();
            db.query_row(&format!("SELECT CAST(x AS TEXT) FROM ({})", compiled.sql), [], |row| row.get(0))
                .map_err(|e| e.to_string())
        };
        assert_eq!(read("5"), Ok(expected.to_owned()));
        for value in ["1.5", "5.0", "'abc'", "'5'", "x'35'", "'2024-01-01'"] {
            assert!(read(value).is_err(), "{ty} {value}: {:?}", read(value));
        }
    }
}

/// Comparisons with a constant use the stored integer, so the constant is rounded to its unit.
#[test]
fn stored_comparisons_at_boundaries() {
    // The rows 1, 2, 3, and 5 hold 2024-01-01, one millisecond later, -1 ms, and one hour later.
    let whole = [(">", "2 5"), (">=", "1 2 5"), ("<", "3"), ("<=", "1 3"), ("==", "1"), ("!=", "2 3 4 5")];
    let between = [(">", "2 5"), (">=", "2 5"), ("<", "1 3"), ("<=", "1 3"), ("==", ""), ("!=", "1 2 3 4 5")];
    let next = [(">", "5"), (">=", "2 5"), ("<", "1 3"), ("<=", "1 2 3"), ("==", "2"), ("!=", "1 3 4 5")];
    let before_1970 = [(">", "1 2 5"), (">=", "1 2 5"), ("<", "3"), ("<=", "3"), ("==", ""), ("!=", "1 2 3 4 5")];
    let minus_one = [(">", "1 2 5"), (">=", "1 2 3 5"), ("<", ""), ("<=", "3"), ("==", "3"), ("!=", "1 2 4 5")];
    // The rows of `d` hold 1500 ms, 1 ms, -1 ms, null, and 0.
    let one_ms = [(">", "1"), (">=", "1 2"), ("<", "3 5"), ("<=", "2 3 5"), ("==", "2"), ("!=", "1 3 4 5")];
    let part_ms = [(">", "1"), (">=", "1"), ("<", "2 3 5"), ("<=", "2 3 5"), ("==", ""), ("!=", "1 2 3 4 5")];
    let minus_part = [(">", "1 2 5"), (">=", "1 2 5"), ("<", "3"), ("<=", "3"), ("==", ""), ("!=", "1 2 3 4 5")];
    let tables = [
        ("ts", "datetime(2024-01-01)", whole),
        ("ts", "datetime(2024-01-01 00:00:00.0005)", between),
        ("ts", "datetime(2024-01-01 00:00:00.001)", next),
        ("ts", "datetime(1969-12-31 23:59:59.9995)", before_1970),
        ("ts", "datetime(1969-12-31 23:59:59.999)", minus_one),
        // The database rounds these, because they are not literals.
        ("ts", "(datetime(2024-01-01) + 0ms)", whole),
        ("ts", "(datetime(2024-01-01) + 0.5ms)", between),
        ("ts", "(datetime(2024-01-01) + 1ms)", next),
        ("ts", "(datetime(1970-01-01) - 0.5ms)", before_1970),
        ("ts", "(datetime(1970-01-01) - 1ms)", minus_one),
        // The rows of `started` hold 2024-01-01, 2038-01-19, -1 s, null, and 1970-01-01.
        ("started", "datetime(1969-12-31 23:59:59.5)", before_1970),
        ("started", "datetime(1969-12-31 23:59:59)", minus_one),
        ("d", "1ms", one_ms),
        ("d", "1.5ms", part_ms),
        ("d", "timespan(-0.5ms)", minus_part),
        ("d", "timespan(-1ms)", minus_one),
    ];
    let mut cases = Vec::new();
    for (column, constant, results) in tables {
        for (op, ids) in results {
            let flipped = match op {
                "<" => ">",
                "<=" => ">=",
                ">" => "<",
                ">=" => "<=",
                other => other,
            };
            cases.push((format!("{column} {op} {constant}"), ids));
            cases.push((format!("{constant} {flipped} {column}"), ids));
            // The same comparison without the stored integer.
            cases.push((format!("{column} + 0s {op} {constant}"), ids));
        }
    }
    for (condition, ids) in [
        ("ts between (datetime(2024-01-01) .. datetime(2024-01-01 00:00:00.0005))", "1"),
        ("ts between (datetime(2024-01-01 00:00:00.0005) .. datetime(2024-01-01 00:00:00.001))", "2"),
        ("ts between (datetime(2024-01-01 00:00:00.0005) .. datetime(2024-01-01 00:00:00.0009))", ""),
        ("ts !between (datetime(2024-01-01) .. datetime(2024-01-01 00:00:00.001))", "3 5"),
        ("ts between (datetime(2024-01-01) .. 1h)", "1 2 5"),
        ("ts between (datetime(2024-01-01) .. ts)", "1 2 5"),
        ("ts between (ago(36500d) .. now())", "1 2 3 5"),
        ("d between (0.5ms .. 1.5ms)", "2"),
        ("d between (timespan(-1.5ms) .. 0s)", "3 5"),
        ("ts > ago(36500d)", "1 2 3 5"),
        ("ts >= now()", ""),
        ("not(ts == datetime(2024-01-01))", "2 3 4 5"),
        ("not(ts > datetime(2024-01-01))", "1 3"),
        ("ts > started", "3 5"),
        ("us >= 0.002ms", "1 5"),
    ] {
        cases.push((condition.to_owned(), ids));
    }
    let cases: Vec<_> = cases
        .iter()
        .map(|(c, ids)| (format!("C | where {c} | project id | sort by id asc"), ids.replace(' ', "; ")))
        .collect();
    expect_calls(&cases.iter().map(|(q, e)| (q.as_str(), e.as_str())).collect::<Vec<_>>());
    expect_calls(&[
        // A rename keeps the stored integer, and an aggregation drops it.
        ("C | project id, x = ts | where x > datetime(2024-01-01) | sort by x | project id", "5; 2"),
        ("C | extend ts = ts + 1h | where ts > datetime(2024-01-01 01:00) | project id | sort by id asc", "2; 5"),
        ("C | summarize by ts | where ts > datetime(2024-01-01) | sort by ts asc | count", "2"),
        ("C | distinct ts, d | where d < 1ms | sort by ts | project d", "0; -1000"),
        ("C | summarize a = countif(ts > datetime(2024-01-01)), b = max(ts) > datetime(2024-01-01)", "2 true"),
    ]);
}

/// Every query in the core's exact-output test must also run.
#[test]
fn golden_queries_run() {
    let events = Table::new("Events")
        .source([TABLE])
        .column("tenant", ScalarType::Long)
        .column("id", ScalarType::Long)
        .column("name", ScalarType::String)
        .column("ts", ScalarType::DateTime)
        .column("v", ScalarType::Real)
        .column("ok", ScalarType::Bool);
    let renamed = Table::new("Renamed")
        .source([CALLS])
        .column("id", ScalarType::Long)
        .add(Column::new("count", ScalarType::Long).source("started"))
        .add(
            Column::new("duration", ScalarType::Timespan)
                .source("d")
                .stored_as(Storage::Integer(TimeUnit::Milliseconds)),
        );
    let schema = Schema::new([events, calls_table("Calls"), renamed]).unwrap();
    let policy = AccessPolicy::new()
        .allow_rows("Events", RowFilter::equals("tenant", 1))
        .hide_column("Events", "tenant")
        .allow_all_rows("Calls")
        .allow_all_rows("Renamed");
    let translator = Translator::new(&schema, &policy).unwrap().max_rows(1000);
    let mut db = connect();
    for query in include_str!("../../kaycue-core/tests/queries.kql").lines() {
        // Rows without a defined order can differ, so compare them sorted.
        let mut pg = db
            .postgres(&translator.compile(query, Dialect::Postgres).unwrap())
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut my =
            db.mysql(&translator.compile(query, Dialect::MySql).unwrap()).unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut lite =
            db.sqlite(&translator.compile(query, Dialect::Sqlite).unwrap()).unwrap_or_else(|e| panic!("{query}: {e}"));
        // `take` without a total order may choose different rows.
        if !query.contains("limit") {
            pg.sort();
            my.sort();
            lite.sort();
            assert_eq!(pg, my, "{query}");
            assert_eq!(pg, lite, "{query}");
        }
    }
}

/// The largest queries that KayCue accepts must also be within each database's own limits.
#[test]
fn large_queries_run() {
    let ones = |n: usize, separator: &str| vec!["id == 1"; n].join(separator);
    let texts = |n: usize| vec!["name"; n].join(", ");
    let list = (0..3000).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
    let sum = format!("id{}", " + 1".repeat(30));
    expect(&[
        (&format!("T | where {} | count", ones(1000, " or ")), "1"),
        (&format!("T | where {} | count", ones(1000, " and ")), "1"),
        (&format!("T | where id in ({list}) | count"), "5"),
        (&format!("T | where id == 1 | project n = strlen(strcat({}))", texts(400)), "2000"),
        (&format!("T | where id == 1 | project n = coalesce({})", texts(351)), "'Error'"),
        (&format!("T | where id == 1{} | project id", format!(" | extend id = {sum}").repeat(20)), "601"),
        (&format!("T | where id == 1{} | project id", " | extend id = id + 1".repeat(36)), "37"),
        (&format!("T | where id == 1{} | project ok", " | extend ok = ok == true".repeat(10)), "true"),
    ]);
}

#[test]
fn sqlite_reads_iso_dates_and_rejects_others() {
    let schema = Schema::new([Table::new("D").column("ts", ScalarType::DateTime)]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("D");
    let translator = Translator::new(&schema, &policy).unwrap();
    let compiled = translator.compile("D", Dialect::Sqlite).unwrap();
    let read = |value: &str| -> Result<Option<String>, String> {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(&format!("CREATE TABLE D (ts); INSERT INTO D VALUES ({value})")).unwrap();
        db.query_row(&compiled.sql, [], |row| row.get(0)).map_err(|e| e.to_string())
    };
    for (value, expected) in [
        ("'2024-01-31'", "2024-01-31T00:00:00.000000Z"),
        ("'2024-01-31 10:30'", "2024-01-31T10:30:00.000000Z"),
        ("'2024-01-31T10:30:00Z'", "2024-01-31T10:30:00.000000Z"),
        ("'2024-01-31T10:30:00.5+05:30'", "2024-01-31T05:00:00.500000Z"),
        ("'2024-01-31 23:59:59.999999'", "2024-01-31T23:59:59.999999Z"),
        ("'1969-12-31T23:59:59.25Z'", "1969-12-31T23:59:59.250000Z"),
        ("'0001-01-01'", "0001-01-01T00:00:00.000000Z"),
    ] {
        assert_eq!(read(value), Ok(Some(expected.to_owned())), "{value}");
    }
    assert_eq!(read("NULL"), Ok(None));
    for value in [
        "1706697000",
        "1706697000.5",
        "'1706697000'",
        "'31/01/2024'",
        "'2024-13-01'",
        "'now'",
        "''",
        "'2024-01-31 nonsense'",
    ] {
        assert!(read(value).is_err(), "{value}: {:?}", read(value));
    }
}

/// Describes how SQLite would run a query.
fn sqlite_plan(db: &rusqlite::Connection, compiled: &CompiledQuery) -> String {
    let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {}", compiled.sql)).unwrap();
    let mut rows = statement.raw_query();
    let mut plan = String::new();
    while let Some(row) = rows.next().unwrap() {
        plan.push_str(&row.get::<_, String>(3).unwrap());
        plan.push('\n');
    }
    plan
}

#[test]
fn sqlite_uses_index_on_stored_datetime() {
    let schema = Schema::new([calls_table("C")]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("C");
    let translator = Translator::new(&schema, &policy).unwrap();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(&format!("CREATE TABLE {CALLS} {CALLS_COLUMNS}; CREATE INDEX c_ts ON {CALLS} (ts)")).unwrap();
    for (query, expected) in [
        ("C | where ts > ago(1h) | take 5", "USING INDEX c_ts (ts>?)"),
        ("C | where ts between (ago(2h) .. ago(1h)) | count", "INDEX c_ts (ts>? AND ts<?)"),
        ("C | where ts == datetime(2024-01-01)", "USING INDEX c_ts (ts=?)"),
        ("C | top 5 by ts", "USING INDEX c_ts"),
    ] {
        let plan = sqlite_plan(&db, &translator.compile(query, Dialect::Sqlite).unwrap());
        assert!(plan.contains(expected) && !plan.contains("TEMP B-TREE"), "{query}\n{plan}");
    }
}

#[test]
fn sqlite_can_use_indexes() {
    let schema =
        Schema::new([Table::new("I").column("id", ScalarType::Long).column("name", ScalarType::String)]).unwrap();
    let policy = AccessPolicy::new().allow_rows("I", RowFilter::equals("id", 1));
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE I (id INTEGER, name TEXT); CREATE INDEX by_both ON I (id, name)").unwrap();
    let query = "I | extend x = id + 1 | where name == 'a' | where x > 1 | take 5";
    let compiled = Translator::new(&schema, &policy).unwrap().compile(query, Dialect::Sqlite).unwrap();
    let plan = sqlite_plan(&db, &compiled);
    assert!(plan.contains("(id=? AND name=?)"), "{plan}");
}
