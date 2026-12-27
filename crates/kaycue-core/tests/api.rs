//! Tests of the public API.

mod common;

use kaycue::*;

fn with<T>(f: impl FnOnce(Translator<'_>) -> T) -> T {
    let (schema, policy) = (common::schema(), common::policy());
    f(Translator::new(&schema, &policy).unwrap())
}

/// Each error as its code and the text that it points at.
fn errors(query: &str) -> Vec<(String, String)> {
    with(|t| t.check(query))
        .into_iter()
        .map(|d| (d.code.as_str().to_owned(), query[d.span.start..d.span.end].to_owned()))
        .collect()
}

#[track_caller]
fn assert_error(query: &str, code: &str, text: &str) {
    assert_eq!(errors(query), [(code.to_owned(), text.to_owned())], "{query}");
}

/// Completion labels at the `^` marker.
fn complete(marked: &str) -> Vec<String> {
    let offset = marked.find('^').unwrap();
    let query = marked.replace('^', "");
    with(|t| t.complete(&query, offset)).items.into_iter().map(|i| i.label).collect()
}

fn hover(marked: &str) -> Option<String> {
    let offset = marked.find('^').unwrap();
    with(|t| t.hover(&marked.replace('^', ""), offset)).map(|h| h.title)
}

#[test]
fn errors_point_at_the_mistake() {
    assert_error("", "syntax", "");
    assert_error("Event | count", "unknown_table", "Event");
    assert_error("Events | wher id == 1", "unknown_operator", "wher");
    assert_error("Events | where nam == 'a'", "unknown_column", "nam");
    assert_error("Events | where lenn(name) == 1", "unknown_function", "lenn");
    assert_error("Events | where id == 'a'", "type_mismatch", "id == 'a'");
    assert_error("Events | where id", "type_mismatch", "id");
    assert_error("Events | where name < 'a'", "type_mismatch", "name < 'a'");
    assert_error("Events | where id ==", "syntax", "");
    assert_error("Events | where id == 1 id", "syntax", "id");
    assert_error("Events | where 1 < id < 3", "syntax", "<");
    assert_error("Events where id == 1", "syntax", "where");
    assert_error("Events | where name == 'abc", "syntax", "'abc");
    assert_error("Events | where id == 5x", "syntax", "5x");
    assert_error("Events | where id == #", "syntax", "#");
    assert_error("Events | where ts > datetime(2024-02-30)", "invalid_value", "datetime(2024-02-30)");
    assert_error("Events | where id == 9223372036854775808", "invalid_value", "9223372036854775808");
    assert_error("Events | where name == 'a\\0'", "invalid_value", "'a\\0'");
    assert_error("Events | where name == 'a\\u0000'", "invalid_value", "'a\\u0000'");
    assert_error("Events | take -1", "invalid_value", "-1");
    assert_error("Events | extend b = bin(id, 0)", "invalid_value", "0");
    assert_error("Events | project id, id", "invalid_name", "id");
    assert_error("Events | extend id + 1", "invalid_name", "id + 1");
    assert_error("Events | summarize id", "type_mismatch", "id");
    assert_error("Events | extend x = sum(id)", "type_mismatch", "sum");
    assert_error("Events | summarize x = sum(sum(id))", "type_mismatch", "sum");
    assert_error("Events | project id | where v > 1", "unknown_column", "v");
}

#[test]
fn unsupported_kql_is_named() {
    assert_error("Events | join Other on id", "unsupported", "join");
    assert_error("Events | where name has 'a'", "unsupported", "has");
    assert_error("Events | where name !has 'a'", "unsupported", "!has");
    assert_error("Events | where name matches regex 'a'", "unsupported", "matches");
    assert_error("Events | extend x = tolower(name)", "unsupported", "tolower");
    assert_error("Events | extend x = v % 2", "unsupported", "v % 2");
    assert_error("Events | where id in (id)", "unsupported", "id");
    assert_error("let x = 1; Events", "unsupported", "let");
    assert_error("Events | count; Events", "unsupported", "Events");
    assert_error("union Events, Calls | take 1", "unsupported", "union");
    assert_error("print x = 1", "unsupported", "print");
    assert_error("search 'a'", "unsupported", "search");
    assert_error("find where id == 1", "unsupported", "find");
    assert_error("range x from 1 to 3 step 1", "unsupported", "range");
}

/// `union` and the others start a statement, so a table with such a name needs quotes.
#[test]
fn statements_are_not_table_names() {
    let names = ["find", "print", "range", "search", "union"];
    let schema = Schema::new(names.map(|n| Table::new(n).column("union", ScalarType::Long))).unwrap();
    let policy = names.iter().fold(AccessPolicy::new(), |p, n| p.allow_all_rows(*n));
    let translator = Translator::new(&schema, &policy).unwrap();
    for name in names {
        let quoted = format!("['{name}'] | where union > 1");
        assert!(translator.check(&quoted).is_empty(), "{name}");
        // Kusto also accepts `range` as a table name.
        let plain = translator.check(&format!("{name} | where union > 1"));
        assert_eq!(plain.is_empty(), name == "range", "{name}");
        assert_eq!(translator.complete(name, name.len()).items[0].insert_text.starts_with("['"), name != "range");
    }
    assert!(translator.check("range").is_empty());
}

fn runs() -> Table {
    Table::new("T")
        .column("id", ScalarType::Long)
        .add(Column::new("b", ScalarType::Bool).stored_as(Storage::Text))
        .key("id")
}

#[test]
fn keys_are_checked() {
    let schema = |t: Table| Schema::new([t]).map_err(|e| e.to_string());
    assert!(schema(runs().key("ID")).unwrap_err().contains("'ID'"));
    assert!(schema(runs().column("j", ScalarType::Dynamic).key("j")).unwrap_err().contains("dynamic"));
    let schema = schema(runs()).unwrap();
    let hidden = AccessPolicy::new().allow_all_rows("T").hide_column("T", "id");
    assert!(Translator::new(&schema, &hidden).unwrap_err().to_string().contains("key"));
    assert!(Translator::new(&schema, &AccessPolicy::new().allow_all_rows("T").hide_column("T", "b")).is_ok());
}

#[test]
fn the_key_survives_until_rows_become_totals() {
    let (schema, policy) = (Schema::new([runs()]).unwrap(), AccessPolicy::new().allow_all_rows("T"));
    let translator = Translator::new(&schema, &policy).unwrap();
    let key = |query: &str| translator.compile(query, Dialect::Sqlite).unwrap().key.map(|k| (k.name, k.ty));
    let named = |name: &str| Some((name.to_owned(), ScalarType::Long));
    for query in ["T", "T | project b", "T | extend id = 'x' | project id", "T | top 2 by id | where b | take 1"] {
        assert_eq!(key(query), named("kaycue_key"), "{query}");
    }
    assert_eq!(key("T | project KayCue_Key = 1, kaycue_key2 = 2"), named("kaycue_key3"));
    for query in ["T | count", "T | distinct id", "T | distinct *", "T | summarize by id", "T | summarize max(id)"] {
        assert_eq!(key(query), None, "{query}");
    }
    // The user cannot name the key, unless the query defines such a column.
    assert!(!translator.check("T | where kaycue_key == 1").is_empty());
    assert_eq!(with(|t| t.compile("Events", Dialect::MySql)).unwrap().key, None);
}

#[test]
fn text_booleans_are_checked() {
    let table = |ty| Schema::new([Table::new("T").add(Column::new("b", ty).stored_as(Storage::Text))]);
    assert!(table(ScalarType::Bool).is_ok());
    for ty in [ScalarType::String, ScalarType::Long, ScalarType::DateTime, ScalarType::Timespan, ScalarType::Dynamic] {
        assert!(table(ty).unwrap_err().to_string().contains("Column 'b'"), "{ty}");
    }
    // A row filter compares the stored text, and takes only a Boolean.
    let schema = Schema::new([runs()]).unwrap();
    let filtered = |filter| AccessPolicy::new().allow_rows("T", filter);
    assert!(Translator::new(&schema, &filtered(RowFilter::equals("b", "true"))).is_err());
    assert!(Translator::new(&schema, &filtered(RowFilter::is_in("b", ["true"]))).is_err());
    let policy = filtered(RowFilter::All(vec![RowFilter::equals("b", false), RowFilter::is_in("b", [true, false])]));
    let out = Translator::new(&schema, &policy).unwrap().compile("T | project id", Dialect::Postgres).unwrap();
    assert_eq!(out.params, ["false".into(), "true".into(), "false".into()] as [Value; 3]);
}

#[test]
fn one_mistake_does_not_hide_or_invent_others() {
    let found = errors("Events | where id == | extend x = nope | take 'a'");
    let expected = [("syntax", "|"), ("unknown_column", "nope"), ("invalid_value", "'a'")];
    assert_eq!(found, expected.map(|(code, text)| (code.to_owned(), text.to_owned())));
    // The failed 'project' could have defined x, so x is not reported.
    assert_error("Events | project x = nope | where x > 1", "unknown_column", "nope");
}

#[test]
fn hidden_data_looks_missing() {
    let message = |q: &str| with(|t| t.check(q)).remove(0).message;
    let normalize = |m: String, name: &str| m.replace(name, "X");
    assert_eq!(normalize(message("Secrets"), "Secrets"), normalize(message("Nothing"), "Nothing"));
    assert_eq!(
        normalize(message("Events | where tenant == 1"), "tenant"),
        normalize(message("Events | where qqqqqq == 1"), "qqqqqq")
    );
    assert!(!message("Secret").contains("Secrets"), "suggests a forbidden table");
    assert!(!message("Events | where tenan == 1").contains("tenant"), "suggests a hidden column");
    assert_eq!(complete("^"), ["Calls", "Docs", "Events", "Renamed", "Runs"]);
    assert!(!complete("Events | where ^").contains(&"tenant".to_owned()));
    assert_eq!(hover("Sec^rets"), None);
    assert_eq!(hover("Events | where ten^ant == 1"), None);
    // A new column may reuse a hidden name without exposing the hidden data.
    let out = with(|t| t.compile("Events | extend tenant = id | distinct *", Dialect::Postgres)).unwrap();
    assert!(out.sql.ends_with("c1 AS \"tenant\" FROM (SELECT c1, c2, c3, c4, c5 FROM (SELECT * FROM (SELECT t.\"tenant\" AS c0, t.\"id\" AS c1, CAST(t.\"name\" AS text) AS c2, CAST(t.\"ts\" AS timestamptz) AS c3, CAST(t.\"v\" AS double precision) AS c4, t.\"ok\" AS c5 FROM \"app\".\"events\" AS t) AS q0 WHERE (c0 = CAST($1 AS bigint))) AS q1 GROUP BY c1, c2, c3, c4, c5) AS q2"), "{}", out.sql);
}

#[test]
fn policy_mistakes_are_rejected() {
    let schema = common::schema();
    let fails = |p: AccessPolicy| assert!(Translator::new(&schema, &p).is_err(), "{p:?}");
    let base = || AccessPolicy::new().allow_all_rows("Events");
    fails(AccessPolicy::new().allow_all_rows("Typo"));
    fails(base().hide_column("Events", "typo"));
    fails(base().hide_column("Secrets", "key"));
    fails(base().allow_rows("Events", RowFilter::equals("typo", 1)));
    fails(base().allow_rows("Events", RowFilter::equals("tenant", "42")));
    fails(base().allow_rows("Events", RowFilter::equals("v", f64::NAN)));
    fails(AccessPolicy::new().allow_all_rows("Secrets").hide_column("Secrets", "key"));
}

#[test]
fn repeated_row_filters_all_apply() {
    let schema = common::schema();
    let policy = AccessPolicy::new()
        .allow_rows("Events", RowFilter::equals("tenant", 1))
        .allow_all_rows("Events")
        .allow_rows("Events", RowFilter::is_in("name", ["a", "b"]))
        .allow_rows("Events", RowFilter::is_in("id", Vec::<i64>::new()));
    let out = Translator::new(&schema, &policy).unwrap().compile("Events", Dialect::MySql).unwrap();
    assert_eq!(out.params, [Value::Long(1), "a".into(), "b".into()]);
    assert!(out.sql.contains("(1 = 0)"), "{}", out.sql);
}

#[test]
fn invalid_schemas_are_rejected() {
    let table = || Table::new("T").column("a", ScalarType::Long);
    assert!(Schema::new([table(), table()]).is_err());
    assert!(Schema::new([table().column("a", ScalarType::Long)]).is_err());
    assert!(Schema::new([table().column("b", ScalarType::Timespan)]).is_err());
    assert!(Schema::new([table().column("x".repeat(64), ScalarType::Long)]).is_err());
    assert!(Schema::new([table().source(["a\0"])]).is_err());
    assert!(Schema::new([Table::new("T")]).is_err());
}

#[test]
fn stored_columns_are_checked() {
    use ScalarType::{DateTime, Long, String, Timespan};
    let table = |t: Table| Schema::new([t]).map_err(|e| e.to_string());
    let fails = |t: Table, text: &str| {
        let message = table(t).unwrap_err();
        assert!(message.contains("Column 'd'") && message.contains(text), "{message}");
    };
    fails(Table::new("T").add(Column::new("d", Long).stored_as(Storage::Integer(TimeUnit::Milliseconds))), "datetime");
    fails(Table::new("T").column("d", Timespan), "milliseconds");
    fails(Table::new("T").add(Column::new("d", String).stored_as(Storage::Integer(TimeUnit::Seconds))), "datetime");
    assert!(table(
        Table::new("T").add(Column::new("ts", DateTime).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
    )
    .is_ok());
    assert!(
        table(Table::new("T").add(Column::new("d", Timespan).stored_as(Storage::Integer(TimeUnit::Seconds)))).is_ok()
    );
    assert!(table(Table::new("T").add(Column::new("ts", DateTime).stored_as(Storage::Native))).is_ok());
}

#[test]
fn column_sources_are_checked() {
    let long = |name: &str, source: &str| Column::new(name, ScalarType::Long).source(source);
    let schema = |a: Column, b: Column| Schema::new([Table::new("T").add(a).add(b)]).map_err(|e| e.to_string());
    assert!(schema(long("a", "b"), long("b", "a")).is_ok());
    assert!(schema(long("a", ""), long("b", "b")).is_err());
    assert!(schema(long("a", "x\0"), long("b", "b")).is_err());
    // Hiding `a` would otherwise leave its data visible in `b`.
    assert!(schema(long("a", "x"), long("b", "x")).unwrap_err().contains("source 'x'"));
    assert!(schema(long("a", "b"), Column::new("b", ScalarType::Long)).is_err());
}

#[test]
fn dynamic_values_must_be_converted() {
    let message = |q: &str| {
        let errors = with(|t| t.check(&format!("Docs | {q}")));
        assert_eq!(errors.len(), 1, "{q}: {errors:?}");
        errors.into_iter().next().unwrap().message
    };
    for (query, function) in [
        ("where input.a", "tobool"),
        ("where not(input.a)", "tobool"),
        ("where input.a and id == 1", "tobool"),
        ("where input.a == id", "tolong"),
        ("where input.a == tostring(input.b)", "tostring"),
        ("where input.a == (id == 1)", "tobool"),
        ("where input.a > 5", "tolong"),
        ("where input.a == 5", "tolong"),
        ("where 5 < input.a", "tolong"),
        ("where input.a != 1.5", "toreal"),
        ("where input.a == input.b", "tostring"),
        ("where input.a in ('x', '5')", "tostring"),
        ("where input.a in ('5', 'x')", "tostring"),
        ("where input.a in (1)", "tolong"),
        ("where input.a in~ ('TRUE')", "tostring"),
        ("where input.a in (true)", "tobool"),
        ("where input.a between (1 .. 2)", "tolong"),
        ("where id between (input.a .. 2)", "tolong"),
        ("where 'x' startswith input.a", "tostring"),
        ("extend x = input.a + 1", "tolong"),
        ("extend x = -input.a", "tolong"),
        ("extend x = strlen(input)", "tostring"),
        ("extend x = strcat('a', input.a)", "tostring"),
        ("extend x = coalesce(input.a, 'a')", "tostring"),
        ("extend x = iff(input.a, 1, 2)", "tobool"),
        ("extend x = iff(true, input.a, 2)", "tolong"),
        ("extend x = bin(input.a, 5)", "tolong"),
        ("sort by input.a", "tostring"),
        ("top 1 by input", "tostring"),
        ("distinct input", "tostring"),
        ("distinct *", "tostring"),
        ("summarize count() by input.a", "tostring"),
        ("summarize dcount(input.a)", "tostring"),
        ("summarize sum(input.a)", "tolong"),
        ("summarize max(input.a)", "tolong"),
        ("summarize countif(input.a)", "tobool"),
    ] {
        let message = message(query);
        assert!(message.contains(&format!("with {function}() first")), "{query}: {message}");
    }
    assert!(message("extend x = tostring(id)").contains("converts only dynamic values"));
    assert!(message("extend x = parse_json('1')").contains("not supported"));
    assert!(message("extend x = todynamic('1')").contains("not supported"));
}

/// Kusto may read these as another type, so it could compare them in another way.
#[test]
fn text_that_looks_like_another_type_needs_a_conversion() {
    let rejected = |text: &str| {
        let errors = with(|t| t.check(&format!("Docs | where input.a == '{text}'")));
        errors.first().is_some_and(|e| e.message.contains("tostring()"))
    };
    for text in [
        "",
        " ",
        "5",
        "-5",
        "+5",
        " 5 ",
        "1.5",
        ".5",
        "1e3",
        "0x1F",
        "true",
        "True",
        "null",
        "NaN",
        "-inf",
        "2024-01-01",
        "2024-01-01T10:30:00Z",
        "2024-01-01 10:30",
        "01/02/2024",
        "10:30:00",
        "1.02:03:04",
        "1d",
        "10ms",
        "74be27de-1e4e-49d9-b579-fe0b331d3642",
        "{",
        "{}",
        "[1]",
        "\"x\"",
    ] {
        assert!(rejected(text), "{text}");
    }
    for text in
        ["x", "ls -la", "Rare value", "admin_tier_0", "3 items", "5 GB", "-rf", "a1", "yes", "é", "/bin/sh", "nullable"]
    {
        assert!(!rejected(text), "{text}");
    }
}

#[test]
fn paths_have_fixed_limits() {
    let first =
        |path: &str| with(|t| t.check(&format!("Docs | project x = {path}"))).into_iter().next().map(|e| e.message);
    let deep = |n: usize| format!("input{}", ".a".repeat(n));
    let key = |n: usize| format!("input['{}']", "k".repeat(n));
    for valid in
        [deep(16), key(256), "input[2147483647]".into(), "input[-2147483647]".into(), "input . a [ 'b' ] [ 0 ]".into()]
    {
        assert_eq!(first(&valid), None, "{valid}");
    }
    for (path, text) in [
        (deep(17).as_str(), "more than 16 parts"),
        (&key(257), "256 bytes"),
        ("input['']", "cannot be empty"),
        ("input['a\"b']", "double quote"),
        ("input['a\\\\b']", "backslash"),
        ("input['a\\nb']", "control character"),
        ("input[2147483648]", "too large"),
        ("input[1.5]", "literal"),
        ("input[id]", "literal"),
        ("input[]", "literal"),
        ("input.", "a name after '.'"),
        ("input.1", "a name after '.'"),
        ("input.where", "['where']"),
        ("id.a", "Only a dynamic value"),
        ("id[0]", "Only a dynamic value"),
        ("tostring(input).a", "Expected"),
        ("nope.a", "no column named 'nope'"),
    ] {
        let message = first(path).unwrap_or_default();
        assert!(message.contains(text), "{path}: {message}");
    }
}

#[test]
fn dynamic_columns_follow_the_access_policy() {
    let schema =
        Schema::new([Table::new("T").column("id", ScalarType::Long).column("j", ScalarType::Dynamic)]).unwrap();
    for filter in [
        RowFilter::equals("j", 1),
        RowFilter::equals("j", "{}"),
        RowFilter::is_in("j", Vec::<Value>::new()),
        RowFilter::All(vec![RowFilter::equals("id", 1), RowFilter::equals("j", true)]),
    ] {
        let error = Translator::new(&schema, &AccessPolicy::new().allow_rows("T", filter)).unwrap_err();
        assert!(error.to_string().contains("dynamic column 'j'"), "{error}");
    }
    let hidden = AccessPolicy::new().allow_all_rows("T").hide_column("T", "j");
    let translator = Translator::new(&schema, &hidden).unwrap();
    assert!(translator.check("T | project j.a")[0].message.contains("no column named 'j'"));
    assert!(translator.check("T | distinct *").is_empty());
    let unit = Column::new("j", ScalarType::Dynamic).stored_as(Storage::Integer(TimeUnit::Seconds));
    assert!(Schema::new([Table::new("T").add(unit)]).is_err());
}

/// Runs an editor test with declared paths. `^` marks the cursor.
fn with_paths<T>(marked: &str, f: impl Fn(Translator, &str, usize) -> T) -> T {
    let input = Column::new("input", ScalarType::Dynamic)
        .known_path("command", ScalarType::String)
        .known_path("exit.code", ScalarType::Long)
        .known_path("exit['file-path']", ScalarType::String)
        .known_path(".exit['where']", ScalarType::Bool)
        .known_path("exit['it\\'s é']", ScalarType::Real)
        .known_path("items[0].id", ScalarType::Long)
        .known_path("items[0].tags[0].name", ScalarType::String)
        .known_path("items", ScalarType::Dynamic)
        .known_path("when", ScalarType::DateTime);
    let secret = Column::new("hidden", ScalarType::Dynamic).known_path("password", ScalarType::String);
    let schema = Schema::new([Table::new("T").column("id", ScalarType::Long).add(input).add(secret)]).unwrap();
    let policy = AccessPolicy::new().allow_all_rows("T").hide_column("T", "hidden");
    let offset = marked.find('^').unwrap();
    f(Translator::new(&schema, &policy).unwrap(), &marked.replace('^', ""), offset)
}

#[test]
fn editors_suggest_known_paths() {
    let keys = |marked: &str| {
        with_paths(marked, |t, query, offset| {
            let items = t.complete(query, offset).items;
            items.iter().map(|i| format!("{} {}", i.insert_text, i.detail)).collect::<Vec<_>>().join(", ")
        })
    };
    let first = "command string, exit dynamic, items dynamic, when datetime";
    let exit = "code long, ['file-path'] string, ['where'] bool, ['it\\'s é'] real";
    for (query, expected) in [
        ("T | where input.^", first),
        ("T | where id == 1 and tolong(input.^) > 5", first),
        ("T | project input.^, id", first),
        ("T | sort by tostring(input.^", first),
        ("T | where input.e^", "exit dynamic"),
        ("T | where input.E^", "exit dynamic"),
        ("T | where input.exit.^", exit),
        ("T | where input['exit'].^", exit),
        ("T | where input [ 'exit' ] . ^", exit),
        ("T | where input.exit.f^", "['file-path'] string"),
        ("T | where input.items[5].^", "id long, tags dynamic"),
        ("T | where input.items[-1].tags[(-2)].^", "name string"),
        ("T | where input.command.^", ""),
        ("T | where input.nope.^", ""),
        ("T | where input.items.^", ""),
        ("T | where id.^", ""),
        ("T | where nope.^", ""),
        // The paths follow a value into other columns.
        ("T | extend e = input.exit | where e.^", exit),
        ("T | project i = input, id | extend x = i.items[0] | project x.^", "id long, tags dynamic"),
        ("T | extend input = input.exit | where input.^", exit),
        ("T | extend input = tostring(input) | where input.^", ""),
        // A mistake elsewhere does not matter.
        ("T | where nope > 1 and input.exit.^ | take", exit),
        // Hidden columns stay hidden.
        ("T | where hidden.^", ""),
    ] {
        assert_eq!(keys(query), expected, "{query}");
    }
    // What the editor inserts must be valid.
    for path in ["exit.['file-path']", "exit.['where']", "exit.['it\\'s é']", "exit.code"] {
        with_paths("^", |t, _, _| assert_eq!(t.check(&format!("T | project input.{path}")), []));
    }
}

#[test]
fn hover_shows_the_type_of_known_paths() {
    let title = |marked: &str| with_paths(marked, |t, query, offset| t.hover(query, offset).map(|h| h.title));
    for (query, expected) in [
        ("T | where input.comm^and == 'x'", Some("command: string")),
        ("T | where input.ex^it.code == 'x'", Some("exit: dynamic")),
        ("T | where input.exit.co^de == 'x'", Some("code: long")),
        ("T | where input['exit']['file-^path'] == 'x'", Some("file-path: string")),
        ("T | project input.items[7].tags[1].na^me", Some("name: string")),
        ("T | extend e = input.exit | project e.co^de", Some("code: long")),
        ("T | project input.no^pe", None),
        ("T | project input.command.co^de", None),
        ("T | project hidden.pass^word", None),
        ("T | project inp^ut.command", Some("input: dynamic")),
    ] {
        assert_eq!(title(query).as_deref(), expected, "{query}");
    }
}

#[test]
fn known_paths_are_only_hints() {
    let compile = |column: Column| {
        let schema = Schema::new([Table::new("T").add(column)]).map_err(|e| e.to_string())?;
        let policy = AccessPolicy::new().allow_all_rows("T");
        let query = "T | where input.a == 'x' | project input.b.c, tolong(input.a)";
        Ok::<_, String>(Translator::new(&schema, &policy).unwrap().compile(query, Dialect::Postgres).unwrap())
    };
    let plain = Column::new("input", ScalarType::Dynamic);
    assert_eq!(compile(plain.clone().known_path("a", ScalarType::Long)), compile(plain.clone()));
    for (path, text) in [
        ("", "Expected"),
        ("a b", "Expected"),
        ("a.", "after '.'"),
        ("a[x]", "literal"),
        ("a | take 1", "Expected"),
        ("a == 1", "Expected"),
        ("where", "keyword"),
        ("['a", "not valid"),
        (&"a.".repeat(20), "16 parts"),
    ] {
        let error = compile(plain.clone().known_path(path, ScalarType::Long)).unwrap_err();
        assert!(error.contains("Column 'input'") && error.contains(text), "{path}: {error}");
    }
    let twice = plain.known_path("a[0]", ScalarType::Long).known_path("a[1]", ScalarType::Long);
    assert!(compile(twice).unwrap_err().contains("declared twice"));
    let text = Column::new("input", ScalarType::String).known_path("a", ScalarType::Long);
    assert!(compile(text).unwrap_err().contains("Only a dynamic column"));
}

#[test]
fn editors_do_not_confuse_keys_with_columns() {
    for query in
        ["Docs | where input.^", "Docs | where input.i^", "Docs | where input.a.^", "Docs | project input.a[0].^"]
    {
        assert!(complete(query).is_empty(), "{query}");
    }
    for query in ["Docs | where input ^", "Docs | where input.a ^", "Docs | where id == 1 and input['a b'][-1].c[0] ^"]
    {
        let found = complete(query);
        assert!(found.contains(&"==".into()) && found.contains(&"contains".into()), "{query}: {found:?}");
        assert!(!found.contains(&"<".into()) && !found.contains(&"between".into()), "{query}: {found:?}");
    }
    assert!(complete("Docs | where input.a == 'x' ^").contains(&"and".to_owned()));
    assert!(complete("Docs | where tostring(in^").contains(&"input".to_owned()));
    assert_eq!(hover("Docs | where isnull(inp^ut.id)").as_deref(), Some("input: dynamic"));
    assert_eq!(hover("Docs | where isnull(input.i^d)"), None);
    assert_eq!(hover("Docs | where isnull(input['i^d'])"), None);
    assert_eq!(hover("Docs | where isnull(input.a[0]['i^d'])"), None);
    assert_eq!(hover("Docs | project ['i^d']").as_deref(), Some("id: long"));
    assert_eq!(hover("Docs | where id == 1 and ['i^d'] == 2").as_deref(), Some("id: long"));
}

#[test]
fn only_the_sql_contains_column_sources() {
    assert_eq!(complete("Renamed | project ^").iter().filter(|c| c.contains("duration")).count(), 1);
    let error = with(|t| t.check("Renamed | where duration_ms > 1s")).remove(0);
    assert_eq!(error.code, DiagnosticCode::UnknownColumn);
    assert_eq!(error.message, "There is no column named 'duration_ms' here. Did you mean 'duration'?");
    let schema = Schema::new([Table::new("T").add(Column::new("a", ScalarType::Long).source("b"))]).unwrap();
    let filter = AccessPolicy::new().allow_rows("T", RowFilter::equals("b", 1));
    assert!(Translator::new(&schema, &filter).is_err());
    assert!(Translator::new(&schema, &AccessPolicy::new().allow_all_rows("T").hide_column("T", "b")).is_err());
}

#[test]
fn row_filters_cannot_use_stored_columns() {
    let schema = Schema::new([Table::new("T")
        .column("id", ScalarType::Long)
        .add(Column::new("ts", ScalarType::DateTime).stored_as(Storage::Integer(TimeUnit::Milliseconds)))
        .add(Column::new("d", ScalarType::Timespan).stored_as(Storage::Integer(TimeUnit::Milliseconds)))])
    .unwrap();
    for column in ["ts", "d"] {
        let policy = AccessPolicy::new().allow_rows("T", RowFilter::equals(column, 5));
        assert!(Translator::new(&schema, &policy).is_err(), "{column}");
    }
}

#[test]
fn user_text_never_reaches_the_sql() {
    let query = r#"Events | where name == "x'; DROP TABLE t; --" | extend ["a\"b`c?$1"] = 1"#;
    let postgres = with(|t| t.compile(query, Dialect::Postgres)).unwrap();
    assert!(!postgres.sql.contains("DROP"));
    assert!(postgres.sql.contains(r#"AS "a""b`c?$1""#), "{}", postgres.sql);
    let mysql = with(|t| t.compile(query, Dialect::MySql)).unwrap();
    assert!(mysql.sql.contains(r#"AS `a"b``c?$1`"#), "{}", mysql.sql);
}

#[test]
fn large_queries_fail_safely_on_a_small_stack() {
    let run = || {
        let nested = |n: usize| format!("Events | where {}ok{}", "(".repeat(n), ")".repeat(n));
        let calls = |n: usize| format!("Events | where {}ok{}", "not(".repeat(n), ")".repeat(n));
        let sum = |n: usize| format!("Events | where id == {}1", "1+".repeat(n));
        let limited = |q: &str| assert!(errors(q).iter().any(|e| e.0 == "limit_exceeded"), "{:.60}", q);
        limited(&nested(10_000));
        limited(&calls(10_000));
        limited(&sum(10_000));
        limited(&format!("Events | where id == {}", "-(".repeat(10_000)));
        limited(&format!("Events{}", " | where ok".repeat(5_000)));
        limited(&" ".repeat(MAX_QUERY_BYTES + 1));
        // Doubling must not grow exponentially, neither here nor in the database's optimizer.
        limited(&format!("Events{}", " | extend id = id + id".repeat(30)));
        limited(&format!("Events | where {}ok{}", "(".repeat(25), " == ok)".repeat(25)));
        let long_or = format!("Events | where {}", vec!["id == 1"; 1000].join(" or "));
        for (query, valid) in [(nested(30), true), (calls(30), true), (sum(30), true), (long_or, true)] {
            assert_eq!(errors(&query).is_empty(), valid, "{query:.60}");
            for dialect in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite] {
                with(|t| t.compile(&query, dialect)).unwrap();
            }
        }
    };
    std::thread::Builder::new().stack_size(512 * 1024).spawn(run).unwrap().join().unwrap();
}

/// Cuts and corrupts valid queries at every position. Nothing may panic, both dialects must
/// agree on validity, and every span must be usable.
#[test]
fn damaged_queries_never_panic() {
    let (schema, policy) = (common::schema(), common::policy());
    let t = Translator::new(&schema, &policy).unwrap();
    for query in include_str!("queries.kql").lines() {
        for (i, c) in query.char_indices() {
            let (head, tail) = (&query[..i], &query[i + c.len_utf8()..]);
            for damaged in
                [head.to_owned(), format!("{head}{tail}"), format!("{head}é|{tail}"), format!("{head}({tail}")]
            {
                let a = t.compile(&damaged, Dialect::Postgres);
                let b = t.compile(&damaged, Dialect::MySql);
                assert_eq!(a.is_ok(), b.is_ok(), "{damaged}");
                if let Err(found) = a {
                    assert!(!found.is_empty(), "{damaged}");
                    for d in found {
                        assert!(damaged.get(d.span.start..d.span.end).is_some(), "{damaged}: {d}");
                    }
                }
                let completions = t.complete(&damaged, i);
                assert!(damaged.get(completions.replace.start..completions.replace.end).is_some());
                t.hover(&damaged, i);
            }
        }
    }
}

#[test]
fn completion_follows_the_context() {
    let has = |marked: &str, label: &str| {
        let items = complete(marked);
        assert!(items.iter().any(|i| i == label), "{marked}: no {label} in {items:?}");
    };
    let only = |marked: &str, labels: &[&str]| assert_eq!(complete(marked), labels, "{marked}");
    only("Ev^", &["Events"]);
    has("Events | ^", "where");
    only("Events | su^", &["summarize"]);
    has("Events | where ^", "name");
    has("Events | where ^", "isnull");
    only("Events | where na^ == 'a' | count", &["name"]);
    has("Events | where name ^", "contains");
    has("Events | where name !con^", "!contains");
    only("Events | where name == 'a' ^", &["and", "or"]);
    has("Events | where name == 'a' and ^", "id");
    has("Events | where id ^", "between");
    only("Events | where name == 'a^", &[]);
    only("Events | where id == 1^", &[]);
    only("Events // com^", &[]);
    only("Events | extend total = id | where tot^", &["total"]);
    only("Events | project id | where n^", &["not", "now"]);
    has("Events | summarize ^", "sum");
    has("Events | summarize sum(^", "v");
    only("Events | summarize count() ^", &["by"]);
    has("Events | summarize count() by ^", "name");
    only("Events | summarize count() by name | where co^", &["count_", "coalesce"]);
    only("Events | sort ^", &["by"]);
    only("Events | top 5 ^", &["by"]);
    only("Events | sort by id ^", &["asc", "desc", "nulls"]);
    only("Events | sort by id nulls ^", &["first", "last"]);
    // An earlier error does not remove the suggestions.
    has("Events | where nope == 1 | where ^", "id");
    let quoted = with(|t| t.complete("Events | extend ['a b'] = 1 | where a", 37));
    assert_eq!(quoted.items[0].insert_text, "['a b']");
    assert_eq!(quoted.replace, Span { start: 36, end: 37 });
}

#[test]
fn hover_describes_words() {
    assert_eq!(hover("Eve^nts").as_deref(), Some("Events: table"));
    assert_eq!(hover("Events | where na^me == 'a'").as_deref(), Some("name: string"));
    assert_eq!(hover("Events | where name^").as_deref(), Some("name: string"));
    assert_eq!(hover("Events | extend na^me = 1").as_deref(), Some("name: long"));
    assert_eq!(hover("Events | extend x = na^me, name = 1").as_deref(), Some("name: string"));
    assert_eq!(hover("Events | where is^null(id)").as_deref(), Some("isnull(value) -> bool"));
    assert_eq!(hover("Events | where name !cont^ains 'a'").as_deref(), Some("text contains text"));
    assert_eq!(hover("Events | ta^ke 1").as_deref(), Some("take count"));
    assert_eq!(hover("Events | where id == ^1"), None);
}

#[test]
fn utf16_offsets() {
    let text = "a😀é|";
    for (byte, utf16) in [(0, 0), (1, 1), (5, 3), (7, 4), (8, 5)] {
        assert_eq!(utf16_offset(text, byte), utf16);
        assert_eq!(byte_offset(text, utf16), byte);
    }
}
