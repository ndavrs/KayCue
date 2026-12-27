//! Connections and tables that the database tests share.

// Each test file uses only a part of this.
#![allow(dead_code)]

use std::time::UNIX_EPOCH;

use kaycue::{CompiledQuery, Dialect, ResultColumn, ScalarType, Value};
use mysql::prelude::Queryable;

pub const TABLE: &str = "kaycue_test_events";

/// Datetimes and timespans stored as integers. One column has only 32 bits.
pub const CALLS: &str = "kaycue_test_calls";
/// Booleans stored as text, in a column that ignores case where the database can do that.
pub const RUNS: &str = "kaycue_test_runs";
/// JSON values whose text is the same on every database.
pub const DOCS: &str = "kaycue_test_docs";

pub const CALLS_COLUMNS: &str = "(id int, ts bigint, started int, d bigint, us bigint)";
pub const CALLS_ROWS: &str = "(1, 1704067200000, 1704067200, 1500, 1500),
    (2, 1704067200001, 2147483647, 1, 1),
    (3, -1, -1, -1, -1),
    (4, NULL, NULL, NULL, NULL),
    (5, 1704070800000, 0, 0, 2)";

/// The column types and values are chosen to differ from the defaults that queries could
/// wrongly rely on: 32-bit integers, 32-bit floats, a case-insensitive collation, and nulls.
pub fn rows(yes: &str, no: &str, tenth: &str) -> String {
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

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("Set {name} to run the database tests. See CLAUDE.md."))
}

pub struct Databases {
    pub postgres: postgres::Client,
    pub mysql: mysql::Conn,
    pub sqlite: rusqlite::Connection,
}

pub fn connect() -> Databases {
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
    let runs = |ty: &str| format!("CREATE TEMPORARY TABLE {RUNS} (id int, name varchar(9), failed {ty}, is_live {ty})");
    db.postgres.batch_execute(&runs("varchar(9)")).unwrap();
    db.mysql.query_drop(runs("varchar(9) CHARACTER SET latin1")).unwrap();
    db.sqlite.execute_batch(&runs("TEXT COLLATE NOCASE")).unwrap();
    db.execute(&format!(
        "INSERT INTO {RUNS} VALUES (1, 'a', 'true', 'true'), (2, 'b', 'false', 'true'), (3, 'c', NULL, 'true'),
         (4, 'd', 'true', 'false'), (5, 'e', 'false', NULL)"
    ));
    db.execute(&format!("CREATE TEMPORARY TABLE {DOCS} (id int, input json)"));
    db.execute(&format!(
        r#"INSERT INTO {DOCS} VALUES (1, '"text"'), (2, '5'), (3, NULL), (4, 'null'), (5, '[1]'), (6, '{{}}'), (7, '""')"#
    ));
    db
}

pub fn show_real(v: f64) -> String {
    format!("{v}")
}

/// The columns that the database returns, with the key at the end.
fn returned(q: &CompiledQuery) -> Vec<&ResultColumn> {
    q.columns.iter().chain(&q.key).collect()
}

impl Databases {
    pub fn mysql_execute(&mut self, sql: &str) {
        self.mysql.query_drop(sql).unwrap();
    }

    /// Runs a statement that is the same on every database.
    pub fn execute(&mut self, sql: &str) {
        self.postgres.batch_execute(sql).unwrap();
        self.mysql.query_drop(sql).unwrap();
        self.sqlite.execute_batch(sql).unwrap();
    }

    pub fn postgres(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        let columns = returned(q);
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
            assert_eq!(row.columns()[i].name(), columns[i].name);
            match columns[i].ty {
                ScalarType::Bool => row.get::<_, Option<bool>>(i).map(|v| v.to_string()),
                ScalarType::Real => row.get::<_, Option<f64>>(i).map(show_real),
                ScalarType::String => row.get::<_, Option<String>>(i).map(|v| format!("'{v}'")),
                ScalarType::Dynamic => row.get::<_, Option<String>>(i),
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
            .map(|r| (0..columns.len()).map(|i| cell(r, i).unwrap_or("null".into())).collect::<Vec<_>>().join(" "))
            .collect())
    }

    pub fn sqlite(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        use rusqlite::types::Value as Sql;
        let columns = returned(q);
        let params = q.params.iter().map(|p| match p {
            Value::Bool(_) => panic!("many SQLite drivers cannot bind a Boolean"),
            Value::Long(v) => Sql::Integer(*v),
            Value::Real(v) => Sql::Real(*v),
            Value::String(v) => Sql::Text(v.clone()),
        });
        let mut statement = self.sqlite.prepare(&q.sql).map_err(|e| e.to_string())?;
        let names: Vec<_> = statement.column_names().into_iter().map(str::to_owned).collect();
        assert_eq!(names, columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>());
        let rows = statement.query_map(rusqlite::params_from_iter(params), |row| {
            let cells = columns.iter().enumerate().map(|(i, column)| {
                Ok(match (row.get(i)?, column.ty) {
                    (Sql::Null, _) => "null".to_owned(),
                    (Sql::Integer(v), ScalarType::Bool) => (v != 0).to_string(),
                    (Sql::Integer(v), ScalarType::Long | ScalarType::Timespan) => v.to_string(),
                    (Sql::Real(v), ScalarType::Real) => show_real(v),
                    (Sql::Text(v), ScalarType::String) => format!("'{v}'"),
                    (Sql::Text(v), ScalarType::Dynamic) => v,
                    (Sql::Text(v), ScalarType::DateTime) => iso_to_micros(&v),
                    (value, ty) => panic!("unexpected {value:?} for {ty}"),
                })
            });
            Ok(cells.collect::<rusqlite::Result<Vec<_>>>()?.join(" "))
        });
        rows.and_then(Iterator::collect).map_err(|e| e.to_string())
    }

    pub fn mysql(&mut self, q: &CompiledQuery) -> Result<Vec<String>, String> {
        let columns = returned(q);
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
            assert_eq!(row.columns_ref()[i].name_str(), columns[i].name);
            match (&row[i], columns[i].ty) {
                (mysql::Value::NULL, _) => "null".into(),
                (mysql::Value::Int(v), ScalarType::Bool) => (*v != 0).to_string(),
                (mysql::Value::Int(v), ScalarType::Long | ScalarType::Timespan) => v.to_string(),
                (mysql::Value::Double(v), ScalarType::Real) => show_real(*v),
                (mysql::Value::Bytes(v), ScalarType::String) => format!("'{}'", String::from_utf8(v.clone()).unwrap()),
                (mysql::Value::Bytes(v), ScalarType::Dynamic) => String::from_utf8(v.clone()).unwrap(),
                (mysql::Value::Date(y, m, d, h, min, s, us), ScalarType::DateTime) => {
                    let days = days_from_civil(i64::from(*y), i64::from(*m), i64::from(*d));
                    let secs = days * 86400 + i64::from(*h) * 3600 + i64::from(*min) * 60 + i64::from(*s);
                    format!("{}us", secs * 1_000_000 + i64::from(*us))
                }
                (value, ty) => panic!("unexpected {value:?} for {ty}"),
            }
        };
        Ok(rows.iter().map(|r| (0..columns.len()).map(|i| cell(r, i)).collect::<Vec<_>>().join(" ")).collect())
    }
}

/// Parses exactly the form that KayCue promises for SQLite, such as `2024-01-31T10:30:00.000000Z`.
pub fn iso_to_micros(text: &str) -> String {
    let n = |range: std::ops::Range<usize>| text[range].parse::<i64>().unwrap();
    assert_eq!((text.len(), &text[10..11], &text[19..20], &text[26..]), (27, "T", ".", "Z"), "{text}");
    let seconds = days_from_civil(n(0..4), n(5..7), n(8..10)) * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19);
    format!("{}us", seconds * 1_000_000 + n(20..26))
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + doy - 719_468
}
