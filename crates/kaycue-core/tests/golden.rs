//! Compares the exact output for `queries.kql` with `golden.txt`. CI runs this on every
//! supported platform, which is how we know that the output is the same everywhere.
//!
//! After an intended change, run the test with UPDATE_GOLDEN=1 and review the difference.

mod common;

use std::fmt::Write;

use kaycue::{Dialect, Translator};

#[test]
fn output_matches_golden_file() {
    let (schema, policy) = (common::schema(), common::policy());
    let translator = Translator::new(&schema, &policy).unwrap().max_rows(1000);
    let mut actual = String::new();
    for query in include_str!("queries.kql").lines() {
        writeln!(actual, "# {query}").unwrap();
        for dialect in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite] {
            let out = translator.compile(query, dialect).unwrap_or_else(|e| panic!("{query}: {e:?}"));
            if dialect == Dialect::Postgres {
                let columns: Vec<_> = out.columns.iter().map(|c| format!("{}: {}", c.name, c.ty)).collect();
                writeln!(actual, "columns: {}", columns.join(", ")).unwrap();
                if let Some(key) = &out.key {
                    writeln!(actual, "key: {}: {}", key.name, key.ty).unwrap();
                }
            }
            writeln!(actual, "{dialect:?}: {}\n  {:?}", out.sql, out.params).unwrap();
        }
        actual.push('\n');
    }
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt"), &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt")).unwrap();
    for (line, (a, e)) in actual.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, e, "golden.txt line {}", line + 1);
    }
    assert_eq!(actual.lines().count(), expected.lines().count());
}
