package kaycue;

import static kaycue.ColumnType.BOOL;
import static kaycue.ColumnType.DATETIME;
import static kaycue.ColumnType.LONG;
import static kaycue.ColumnType.REAL;
import static kaycue.ColumnType.STRING;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNotSame;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.ObjectInputStream;
import java.io.ObjectOutputStream;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.Callable;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicLong;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.function.Executable;

class UnitTest {
    private final KayCue kaycue = new KayCue(Map.of("Events", events(), "Secrets", new Table().column("key", STRING)));
    private final UserQueries user = kaycue.forUser(Map.of("Events", tenant(42)));

    private static Table events() {
        return new Table().source("app", "events").column("tenant", LONG).column("id", LONG).column("name", STRING)
                .column("ts", DATETIME).column("v", REAL).column("ok", BOOL);
    }

    private static Access tenant(long id) {
        return Access.where("tenant", id).hide("tenant");
    }

    private List<Object> params(Access rule) {
        return kaycue.forUser(Map.of("Events", rule)).compile("Events", Dialect.POSTGRES).params();
    }

    private static void rejected(Executable code) {
        assertThrows(KayCueConfigException.class, code);
    }

    @Test
    void compilesAQuery() {
        String query = "Events | where id == 9007199254740993 and v > 3.0 and ok == true | project id";
        CompiledQuery out = user.compile(query, Dialect.POSTGRES);
        assertTrue(out.sql().matches("SELECT c1 AS \"id\" FROM .*\"app\"\\.\"events\".*\\$4.*"), out.sql());
        // A whole number for a real column stays a Double.
        assertEquals(List.of(42L, 9007199254740993L, 3.0, true), out.params());
        assertEquals(List.of(new CompiledQuery.Column("id", LONG)), out.columns());
        assertTrue(user.compile("Events", Dialect.MYSQL).sql().matches(".*`app`\\.`events`.*\\?.*"));
        // SQLite drivers cannot bind a Boolean, so it becomes an integer.
        assertEquals(List.of(42L, 1L), user.compile("Events | where ok == true", Dialect.SQLITE).params());
        assertEquals(ColumnType.TIMESPAN, user.compile("Events | project a = ts - ts", Dialect.MYSQL).columns().get(0).type());
    }

    @Test
    void maxRowsLimitsTheResult() {
        UserQueries limited = kaycue.forUser(Map.of("Events", tenant(42)), 10);
        assertEquals(List.of(42L, 10L), limited.compile("Events", Dialect.MYSQL).params());
        kaycue.forUser(Map.of(), 0xFFFF_FFFFL);
        rejected(() -> kaycue.forUser(Map.of("Events", tenant(42)), -1));
        rejected(() -> kaycue.forUser(Map.of("Events", tenant(42)), 0x1_0000_0000L));
    }

    @Test
    void reportsErrorsWithStringIndexes() throws Exception {
        String query = "Events | where name == '😀' and nope == 1";
        KqlException error = assertThrows(KqlException.class, () -> user.compile(query, Dialect.POSTGRES));
        Diagnostic diagnostic = error.diagnostics().get(0);
        assertEquals("unknown_column", diagnostic.code());
        assertEquals("nope", query.substring(diagnostic.span().start(), diagnostic.span().end()));
        assertEquals(diagnostic.message(), error.getMessage());
        assertEquals(List.of(), user.check("Events"));
        assertEquals(error.diagnostics(), user.check(query));

        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        new ObjectOutputStream(bytes).writeObject(error);
        Object copy = new ObjectInputStream(new ByteArrayInputStream(bytes.toByteArray())).readObject();
        assertEquals(error.diagnostics(), ((KqlException) copy).diagnostics());
    }

    @Test
    void completesAndDescribesWordsAfterASurrogatePair() {
        String query = "Events | where name == '😀' and na";
        Completions completions = user.complete(query, query.length());
        assertEquals("na", query.substring(completions.replace().start(), completions.replace().end()));
        assertEquals(List.of(new Completions.Item("name", "name", "column", "string", "")), completions.items());
        assertEquals("name: string", user.hover(query + "me", query.length()).orElseThrow().title());
        assertEquals(Optional.empty(), user.hover("Events | ", 100));
        assertEquals(user.complete(query, query.length()), user.complete(query, Integer.MAX_VALUE));
    }

    @Test
    void hidesTablesWithoutARuleAndHiddenColumns() {
        assertEquals("unknown_table", user.check("Secrets").get(0).code());
        assertEquals("unknown_column", user.check("Events | project tenant").get(0).code());
        assertEquals(List.of("Events"), user.complete("", 0).items().stream().map(Completions.Item::label).toList());
    }

    @Test
    void aMistakeInAConditionNeverAllowsMoreRows() {
        List<Object> values = new ArrayList<>(Arrays.asList(null, Double.NaN, Double.POSITIVE_INFINITY, Float.NaN,
                Float.NEGATIVE_INFINITY, "42", 1.5, 0x1p53, BigInteger.TWO.pow(63), new BigDecimal(42), new AtomicLong(42), 'a',
                Optional.of(42), List.of(42), new long[] {42}, Map.of("equals", 42), true));
        for (Object value : values) {
            rejected(() -> kaycue.forUser(Map.of("Events", Access.where("tenant", value))));
            rejected(() -> kaycue.forUser(Map.of("Events", Access.where("id", 1).and("tenant", value))));
            rejected(() -> kaycue.forUser(Map.of("Events", Access.where(Collections.singletonMap("tenant", value)))));
            rejected(() -> kaycue.forUser(Map.of("Events", Access.whereIn("tenant", Arrays.asList(1, value)))));
        }
        rejected(() -> Access.where(null, 42));
        rejected(() -> Access.where((Map<String, ?>) null));
        rejected(() -> Access.where(Map.of()));
        rejected(() -> Access.whereIn("tenant", null));
        rejected(() -> Access.where("name", "\ud800"));
        rejected(() -> kaycue.forUser(Map.of("Events", Access.where("typo", 42))));
    }

    @Test
    void aMistakeInARuleNeverAllowsMoreRows() {
        rejected(() -> Access.allRows().and("tenant", 42));
        rejected(() -> Access.allRows().andIn("tenant", List.of(42)));
        rejected(() -> Access.allRows().hide((String[]) null));
        rejected(() -> Access.allRows().hide("id", null));
        rejected(() -> kaycue.forUser(Map.of("Events", Access.allRows().hide("typo"))));
        rejected(() -> kaycue.forUser(Map.of("Typo", Access.allRows())));
        rejected(() -> kaycue.forUser(Collections.singletonMap("Events", null)));
        rejected(() -> kaycue.forUser(Collections.singletonMap(null, Access.allRows())));
        rejected(() -> kaycue.forUser(null));
        rejected(() -> kaycue.forUser(null, 10));
        // Without rules, nothing is visible.
        assertEquals("unknown_table", kaycue.forUser(Map.of()).check("Events").get(0).code());
        assertEquals(List.of(), params(Access.allRows()));
    }

    @Test
    void conditionsApplyEvenIfTheReturnedObjectIsIgnored() {
        Access rule = Access.where("tenant", 42);
        rule.and("id", 7);
        rule.andIn("name", List.of("a"));
        rule.hide("tenant");
        assertEquals(List.of(42L, 7L, "a"), params(rule));
        assertEquals(1, kaycue.forUser(Map.of("Events", rule)).check("Events | project tenant").size());
    }

    @Test
    void changingTheOptionsLaterDoesNotChangeTheAccess() {
        List<Object> ids = new ArrayList<>(List.of(1, 2));
        Access rule = Access.whereIn("tenant", ids).hide("tenant");
        Map<String, Access> rules = new HashMap<>(Map.of("Events", rule));
        UserQueries queries = kaycue.forUser(rules);
        ids.add(3);
        rule.and("id", 7).hide("id");
        rules.put("Secrets", Access.allRows());
        assertEquals(List.of(1L, 2L), queries.compile("Events | project id", Dialect.POSTGRES).params());
        assertEquals(1, queries.check("Secrets").size());
        assertThrows(UnsupportedOperationException.class, () -> queries.compile("Events", Dialect.MYSQL).params().clear());
    }

    @Test
    void acceptsEveryIntegerTypeAndList() {
        for (Object one : List.of((byte) 1, (short) 1, 1, 1L, BigInteger.ONE, 1.0, 1f)) {
            assertEquals(List.of(1L), params(Access.where("tenant", one)));
        }
        assertEquals(List.of(Long.MIN_VALUE), params(Access.where("tenant", Long.MIN_VALUE)));
        Map<String, Object> where = new LinkedHashMap<>();
        where.put("v", 3.0);
        where.put("ok", false);
        where.put("name", "é😀");
        assertEquals(List.of(3.0, false, "é😀"), params(Access.where(where)));
        // The core accepts only floating-point values for a real column.
        assertEquals(List.of(3.0), params(Access.where("v", 3)));
        rejected(() -> params(Access.where("v", (1L << 53) + 1)));
        assertEquals(List.of(), params(Access.whereIn("tenant", List.of())));
        String none = kaycue.forUser(Map.of("Events", Access.whereIn("tenant", List.of()))).compile("Events", Dialect.MYSQL).sql();
        assertTrue(none.contains("1 = 0"), none);
    }

    @Test
    void rejectsAnInvalidSchema() {
        rejected(() -> new KayCue(null));
        rejected(() -> new KayCue(Collections.singletonMap("T", null)));
        rejected(() -> new KayCue(Collections.singletonMap(null, events())));
        for (Table table : List.of(new Table(), new Table().column("a", ColumnType.TIMESPAN), new Table().column("", LONG),
                new Table().column("a", LONG, TimeUnit.SECONDS),
                new Table().column("a", LONG).column("a", LONG), new Table().column("a", LONG).source(),
                new Table().column("a", LONG).source(""), new Table().column("a", LONG).source("a\0"))) {
            rejected(() -> new KayCue(Map.of("T", table)));
        }
        rejected(() -> new Table().column("a", null));
        rejected(() -> new Table().column("a", null, TimeUnit.SECONDS));
        rejected(() -> new Table().column("a", DATETIME, (TimeUnit) null));
        rejected(() -> new Table().column("a", DATETIME, (String) null));
        rejected(() -> new Table().path("a", "b", LONG));
        rejected(() -> new Table().column("a", ColumnType.DYNAMIC).path("a", null, LONG));
        rejected(() -> new Table().column("a", ColumnType.DYNAMIC).path("a", "b", null));
        rejected(() -> new KayCue(Map.of("T", new Table().column("a", ColumnType.DYNAMIC).path("a", "b c", LONG))));
        rejected(() -> new KayCue(Map.of("T", new Table().column("a", LONG).path("a", "b", LONG))));
        rejected(() -> new Table().column("a", DATETIME, TimeUnit.SECONDS, null));
        rejected(() -> new Table().column("a", DATETIME, (TimeUnit) null, "b"));
        rejected(() -> new Table().column("a", LONG, "\udc00"));
        rejected(() -> new KayCue(Map.of("T", new Table().column("a", LONG, "b").column("b", LONG))));
        rejected(() -> new Table().column(null, LONG));
        rejected(() -> new Table().source((String[]) null));
        rejected(() -> new Table().source("a", null));
        rejected(() -> new Table().source("\udc00"));
    }

    @Test
    void rejectsInvalidArguments() {
        assertThrows(NullPointerException.class, () -> user.compile(null, Dialect.POSTGRES));
        assertThrows(NullPointerException.class, () -> user.compile("Events", null));
        assertThrows(NullPointerException.class, () -> user.check(null));
        assertThrows(NullPointerException.class, () -> kaycue.sessionSetup(null));
        assertThrows(IllegalArgumentException.class, () -> user.complete("Events", -1));
        assertThrows(IllegalArgumentException.class, () -> user.hover("Events", -1));
        rejected(() -> Dialect.fromName("oracle"));
        rejected(() -> Dialect.fromName(null));
        rejected(() -> ColumnType.fromName("integer"));
        rejected(() -> TimeUnit.fromName("minutes"));
        rejected(() -> TimeUnit.fromName(null));
        rejected(() -> Storage.fromName("Text"));
        rejected(() -> new Table().column("a", BOOL, (Storage) null));
        rejected(() -> new Table().key(null));
        rejected(() -> new KayCue(Map.of("T", new Table().column("a", LONG, Storage.TEXT))));
        rejected(() -> new KayCue(Map.of("T", new Table().column("a", LONG).key("b"))));
    }

    @Test
    void readsBooleansThatAreStoredAsTextAndCarriesTheKey() {
        KayCue other = new KayCue(Map.of("Runs", new Table().column("id", LONG).column("failed", BOOL, Storage.TEXT).key("id")));
        UserQueries user = other.forUser(Map.of("Runs", Access.where("failed", true)));
        CompiledQuery query = user.compile("Runs | project failed", Dialect.SQLITE);
        assertEquals(List.of("true"), query.params());
        assertEquals(List.of(new CompiledQuery.Column("failed", BOOL)), query.columns());
        assertEquals(new CompiledQuery.Column("kaycue_key", LONG), query.key());
        assertEquals(null, user.compile("Runs | count", Dialect.SQLITE).key());
        rejected(() -> other.forUser(Map.of("Runs", Access.allRows().hide("id"))));
    }

    @Test
    void suggestsTheKnownPathsOfADynamicColumn() {
        Table docs = new Table().column("input", ColumnType.DYNAMIC, "input_json").path("input", "command", STRING)
                .path("input", "exit.code", LONG).path("input", "['file-path']", STRING);
        KayCue other = new KayCue(Map.of("Docs", docs));
        docs.path("input", "later", LONG);
        UserQueries queries = other.forUser(Map.of("Docs", Access.allRows()));
        assertEquals(List.of("command string", "exit dynamic", "['file-path'] string"), queries.complete("Docs | where input.", 19)
                .items().stream().map(i -> i.insertText() + " " + i.detail()).toList());
        assertEquals("code: long", queries.hover("Docs | where input.exit.code", 25).orElseThrow().title());
    }

    @Test
    void columnsCanHaveAnotherNameInTheDatabase() {
        Table calls = new Table().column("level", STRING, "severity").column("ts", DATETIME, TimeUnit.SECONDS, "created");
        KayCue other = new KayCue(Map.of("Calls", calls));
        CompiledQuery query = other.forUser(Map.of("Calls", Access.where("level", "error")))
                .compile("Calls | where ts > datetime(2024-01-01)", Dialect.POSTGRES);
        assertEquals(List.of("level", "ts"), query.columns().stream().map(CompiledQuery.Column::name).toList());
        assertTrue(query.sql().contains("t.\"severity\"") && query.sql().contains("t.\"created\""), query.sql());
        rejected(() -> other.forUser(Map.of("Calls", Access.where("severity", "error"))));
    }

    @Test
    void readsDatetimesAndTimespansThatAreStoredAsIntegers() {
        Table calls = new Table().column("id", LONG).column("ts", DATETIME, TimeUnit.MILLISECONDS)
                .column("d", ColumnType.TIMESPAN, TimeUnit.SECONDS);
        CompiledQuery query = new KayCue(Map.of("Calls", calls)).forUser(Map.of("Calls", Access.allRows()))
                .compile("Calls | where ts > datetime(2024-01-01) and d > 1m", Dialect.SQLITE);
        assertEquals(List.of(1704067200000L, 60L), query.params());
        assertEquals(List.of(LONG, DATETIME, ColumnType.TIMESPAN), query.columns().stream().map(CompiledQuery.Column::type).toList());
    }

    @Test
    void namesDoNotDependOnTheLocale() {
        Locale before = Locale.getDefault();
        Locale.setDefault(Locale.forLanguageTag("tr-TR"));
        try {
            assertEquals(Dialect.SQLITE, user.compile("Events", Dialect.SQLITE).dialect());
            assertEquals(ColumnType.TIMESPAN, ColumnType.fromName("timespan"));
            assertEquals(TimeUnit.MILLISECONDS, TimeUnit.fromName("milliseconds"));
        } finally {
            Locale.setDefault(before);
        }
    }

    @Test
    void survivesUnusualTextAndKeepsSchemasSeparate() {
        // Half of a surrogate pair becomes one replacement character, so positions stay the same.
        String broken = "Events | where name == '\ud800x\udc00\udc00😀' and nope == 1";
        Span span = user.check(broken).get(0).span();
        assertEquals("nope", broken.substring(span.start(), span.end()));
        assertEquals(List.of(42L, "\ufffdx"), user.compile("Events | where name == '\udfffx'", Dialect.POSTGRES).params());

        assertFalse(user.check("(".repeat(60_000)).isEmpty());
        assertEquals("limit_exceeded", user.check("Events | where " + "(".repeat(60_000)).get(0).code());
        assertEquals("limit_exceeded", user.check("x".repeat(1_000_000)).get(0).code());
        KayCue other = new KayCue(Map.of("Other", new Table().column("a", LONG)));
        assertEquals(List.of(), other.forUser(Map.of("Other", Access.allRows())).check("Other"));
        assertEquals(List.of(), user.check("Events"));
    }

    @Test
    void startsANewInstanceAfterAFailure() throws Exception {
        assertNotNull(instance());
        Object before = instance();
        // Endive stops when the thread is interrupted, which can leave the core in the middle of a call.
        Thread.currentThread().interrupt();
        try {
            assertThrows(RuntimeException.class, () -> user.check("Events | where nope == 1"));
            assertNull(instance());
        } finally {
            assertTrue(Thread.interrupted());
        }
        assertEquals(List.of(42L), user.compile("Events", Dialect.POSTGRES).params());
        assertNotSame(before, instance());
    }

    private Object instance() throws ReflectiveOperationException {
        var field = KayCue.class.getDeclaredField("instance");
        field.setAccessible(true);
        return field.get(kaycue);
    }

    @Test
    void threadsNeverSeeEachOthersRules() throws Exception {
        var pool = Executors.newFixedThreadPool(8);
        try {
            Collection<Callable<Void>> tasks = new ArrayList<>();
            for (long id = 0; id < 8; id++) {
                long tenant = id;
                tasks.add(() -> {
                    UserQueries queries = kaycue.forUser(Map.of("Events", tenant(tenant)));
                    for (int i = 0; i < 200; i++) {
                        String query = "Events | where id == " + i;
                        List<Object> expected = List.of(tenant, (long) i);
                        assertEquals(expected, queries.compile(query, Dialect.POSTGRES).params());
                        assertEquals(1, queries.check("Events | where x" + tenant).get(0).span().end() - 16);
                    }
                    return null;
                });
            }
            for (Future<Void> result : pool.invokeAll(tasks)) {
                result.get();
            }
        } finally {
            pool.shutdown();
        }
    }

    @Test
    void providesTheSessionSetupStatements() {
        assertEquals("SET TIME ZONE 'UTC'", kaycue.sessionSetup(Dialect.POSTGRES));
        assertEquals("SET time_zone = '+00:00'", kaycue.sessionSetup(Dialect.MYSQL));
        assertNotNull(kaycue.sessionSetup(Dialect.SQLITE));
    }

    @Test
    void jdbcSqlConvertsOnlyPlaceholders() throws Exception {
        // Names can contain anything that looks like a placeholder or a quote.
        String name = "a\"$1' ?\"\"$2{";
        KayCue odd = new KayCue(Map.of("T", new Table().source("s$1\"?", "t'$1").column(name, STRING).column("$2", LONG)));
        UserQueries queries = odd.forUser(Map.of("T", Access.where("$2", 1)));
        String query = "T | where ['" + name.replace("'", "\\'") + "'] == '$1 ?' | project ['$2'], ['" + name.replace("'", "\\'") + "']";
        CompiledQuery out = queries.compile(query, Dialect.POSTGRES);
        assertEquals(List.of(1L, "$1 ?"), out.params());
        String expected = out.sql().replace("CAST($1 AS", "CAST(? AS").replace("CAST($2 AS", "CAST(? AS");
        assertEquals(expected, out.jdbcSql());
        assertTrue(out.jdbcSql().contains("\"s$1\"\"?\".\"t'$1\""), out.jdbcSql());
        assertEquals(queries.compile(query, Dialect.MYSQL).sql(), queries.compile(query, Dialect.MYSQL).jdbcSql());

        // Every query that the core is tested with.
        Table calls = new Table().column("id", LONG).column("ts", DATETIME, TimeUnit.MILLISECONDS)
                .column("started", DATETIME, TimeUnit.SECONDS).column("d", ColumnType.TIMESPAN, TimeUnit.MILLISECONDS)
                .column("us", ColumnType.TIMESPAN, TimeUnit.MICROSECONDS);
        Table renamed = new Table().column("id", LONG).column("count", LONG, "n")
                .column("duration", ColumnType.TIMESPAN, TimeUnit.MILLISECONDS, "duration_ms");
        UserQueries limited = new KayCue(Map.of("Events", events(), "Calls", calls, "Renamed", renamed,
                "Docs", new Table().column("id", LONG).column("input", ColumnType.DYNAMIC)))
                .forUser(Map.of("Events", tenant(42), "Calls", Access.allRows(), "Renamed", Access.allRows(), "Docs", Access.allRows()), 1000);
        for (String line : Files.readAllLines(QUERIES)) {
            CompiledQuery compiled = limited.compile(line, Dialect.POSTGRES);
            String sql = compiled.sql();
            for (int i = compiled.params().size(); i > 0; i--) {
                sql = sql.replace("$" + i, "?");
            }
            assertEquals(sql.replace("\"odd \"\"`? name\"", ""), compiled.jdbcSql().replace("\"odd \"\"`? name\"", ""), line);
        }
    }

    private static final Path QUERIES = Path.of("../../crates/kaycue-core/tests/queries.kql");

    @Test
    void jdbcSqlRejectsUnexpectedPlaceholders() {
        for (String sql : List.of("$2", "$1 $1", "$1 $3", "$01", "$", "$$a$$", "$1", "$1 $2 $3", "$1 $2 ?", "$1 $2 'a", "$1 \"$2")) {
            CompiledQuery query = new CompiledQuery(Dialect.POSTGRES, sql, List.of(1L, 2L), List.of(), null);
            assertThrows(IllegalStateException.class, query::jdbcSql, sql);
        }
        CompiledQuery query = new CompiledQuery(Dialect.POSTGRES, "$1,$2", List.of(1L, 2L), List.of(), null);
        assertEquals("?,?", query.jdbcSql());
    }

    @Test
    void containsTheFilesFromDist() {
        for (String file : List.of("kaycue/internal/kaycue.wasm", "META-INF/LICENSE", "META-INF/NOTICE", "META-INF/THIRD_PARTY_LICENSES.txt")) {
            assertNotNull(KayCue.class.getClassLoader().getResource(file), file);
        }
    }
}
