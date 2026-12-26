package kaycue;

import static kaycue.ColumnType.BOOL;
import static kaycue.ColumnType.DATETIME;
import static kaycue.ColumnType.LONG;
import static kaycue.ColumnType.REAL;
import static kaycue.ColumnType.STRING;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import example.Database;
import com.google.gson.JsonParser;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.time.Instant;
import java.time.OffsetDateTime;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.TimeZone;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/**
 * Checks that the real drivers accept KayCue's parameters. The SQL itself is tested in crates/kaycue-db-tests, which
 * uses the same environment variables.
 */
@Tag("databases")
class DatabasesTest {
    /** Looks like placeholders and JDBC escapes to a driver that does not respect quotes. */
    private static final String ODD = "it's $1 ? {d 'x'} \"`$2";

    private static final TimeZone TIME_ZONE = TimeZone.getDefault();

    private final KayCue kaycue = new KayCue(Map.of("T", new Table().source("kaycue_java_test").column("id", LONG)
            .column("name", STRING).column("ts", DATETIME).column("v", REAL).column("ok", BOOL).column(ODD, LONG),
            "J", new Table().source("kaycue_java_test").column("id", LONG).column("j", ColumnType.DYNAMIC)));
    private final UserQueries user =
            kaycue.forUser(Map.of("T", Access.whereIn("id", List.of(1, 2, 9007199254740993L)), "J", Access.allRows()), 100);

    /** Finds mistakes that only show up when the application does not run in UTC. */
    @BeforeAll
    static void useAnotherTimeZone() {
        TimeZone.setDefault(TimeZone.getTimeZone("Asia/Kolkata"));
    }

    @AfterAll
    static void restoreTheTimeZone() {
        TimeZone.setDefault(TIME_ZONE);
    }

    @Test
    void sqlite() throws Exception {
        run("sqlite::memory:");
    }

    @Test
    void postgres() throws Exception {
        run(address("KAYCUE_POSTGRES_URL"));
    }

    @Test
    void mysql() throws Exception {
        run(address("KAYCUE_MYSQL_URL"));
    }

    private static String address(String variable) {
        return Objects.requireNonNull(System.getenv(variable), "Set " + variable + " to run this test.");
    }

    private void run(String address) throws Exception {
        try (Database db = Database.open(address, kaycue)) {
            String quote = db.dialect() == Dialect.MYSQL ? "`" : "\"";
            String odd = quote + ODD.replace(quote, quote + quote) + quote;
            db.execute("DROP TABLE IF EXISTS kaycue_java_test");
            db.execute("CREATE TABLE kaycue_java_test (id bigint, name varchar(20), ts " + db.timestampType()
                    + ", v double precision, ok boolean, " + odd + " bigint)");
            try {
                db.execute("INSERT INTO kaycue_java_test VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true, 7),"
                        + " (2, 'é😀', '2024-01-01 11:00:00', 1e300, false, 8), (9007199254740993, 'A', NULL, NULL, NULL, NULL),"
                        + " (3, 'b', NULL, 1, true, 9)");
                check(db);
                db.execute("ALTER TABLE kaycue_java_test ADD COLUMN j json");
                db.execute("UPDATE kaycue_java_test SET j = '{\"é k\": \"😀\", \"n\": [5, 1.5, 7]}' WHERE id = 1");
                checkJson(db);
            } finally {
                db.execute("DROP TABLE kaycue_java_test");
            }
        }
    }

    private void check(Database db) throws Exception {
        assertEquals(List.of(1L, 2L, 9007199254740993L), ids(db, "T | sort by id asc"));
        assertEquals(List.of(9007199254740993L), ids(db, "T | where id == 9007199254740993"));
        assertEquals(List.of(1L), ids(db, "T | where v == 0.1 and ok == true"));
        assertEquals(List.of(2L), ids(db, "T | where v == 1e300 and ok == false"));
        assertEquals(List.of(2L), ids(db, "T | where name == 'é😀'"));
        assertEquals(List.of(1L), ids(db, "T | where name =~ 'a' | sort by id asc | take 1"));
        assertEquals(List.of(2L), ids(db, "T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)"));
        String odd = "['" + ODD.replace("'", "\\'") + "']";
        assertEquals(List.of(2L), ids(db, "T | where " + odd + " == 8 and v > 3.0 and name != '? $1'"));

        CompiledQuery query = user.compile("T | where id == 1 | extend day = bin(ts, 1d)", db.dialect());
        try (PreparedStatement statement = query.prepare(db.connection()); ResultSet row = statement.executeQuery()) {
            if (db.dialect() == Dialect.MYSQL) {
                // The driver falls back to inserting the values into the SQL text if this option is missing.
                assertTrue(statement.getClass().getSimpleName().contains("ServerPreparedStatement"), statement.getClass().getName());
            }
            assertTrue(row.next());
            assertEquals(query.columns().size(), row.getMetaData().getColumnCount());
            assertTrue(row.getBoolean("ok"));
            assertEquals(0.1, row.getDouble("v"));
            assertEquals(7L, row.getLong(ODD));
            assertEquals(Instant.parse("2024-01-01T10:00:00Z"), instant(db, row, "ts"));
            assertEquals(Instant.parse("2024-01-01T00:00:00Z"), instant(db, row, "day"));
        }
    }

    private void checkJson(Database db) throws Exception {
        CompiledQuery query = user.compile("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j", db.dialect());
        try (PreparedStatement statement = query.prepare(db.connection()); ResultSet row = statement.executeQuery()) {
            assertTrue(row.next());
            assertEquals("😀", row.getString("s"));
            assertEquals(7L, row.getLong("n"));
            assertEquals(JsonParser.parseString("{\"é k\": \"😀\", \"n\": [5, 1.5, 7]}"), JsonParser.parseString(row.getString("j")));
            assertFalse(row.next());
        }
    }

    private static Instant instant(Database db, ResultSet row, String column) throws Exception {
        // SQLite has no datetime type, so KayCue returns text.
        return db.dialect() == Dialect.SQLITE
                ? Instant.parse(row.getString(column))
                : row.getObject(column, OffsetDateTime.class).toInstant();
    }

    private List<Long> ids(Database db, String query) throws Exception {
        List<Long> ids = new ArrayList<>();
        CompiledQuery compiled = user.compile(query + " | project id", db.dialect());
        try (PreparedStatement statement = compiled.prepare(db.connection()); ResultSet rows = statement.executeQuery()) {
            while (rows.next()) {
                ids.add(rows.getLong("id"));
            }
        }
        return ids;
    }
}
