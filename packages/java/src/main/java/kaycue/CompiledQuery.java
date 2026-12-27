package kaycue;

import java.sql.Connection;
import java.sql.PreparedStatement;
import java.sql.SQLException;
import java.util.List;

/**
 * A translated query. For JDBC, {@link #prepare} is the simplest way to run it.
 *
 * @param dialect the database that the SQL is for
 * @param sql the SQL, with the placeholders that the database itself uses. For Postgres, these are {@code $1},
 *     {@code $2}, and so on, which JDBC does not accept.
 * @param params the values to bind, in order. Each is a {@link Boolean}, {@link Long}, {@link Double}, or {@link String}.
 * @param columns the columns of the result, in order
 * @param key the column that identifies the table row behind each result row. The database returns it as one more column
 *     after {@code columns}, and the user did not ask for it, so do not show it. Its name can differ between queries. It
 *     is null if the table has no {@link Table#key}, and after {@code summarize}, {@code distinct}, and {@code count}.
 */
public record CompiledQuery(Dialect dialect, String sql, List<Object> params, List<Column> columns, Column key) {
    public CompiledQuery {
        params = List.copyOf(params);
        columns = List.copyOf(columns);
    }

    /** A column of the result. */
    public record Column(String name, ColumnType type) {}

    /**
     * Creates a statement and binds the values. The caller must close it.
     *
     * <p>Set a query timeout before you run it, because a valid query can still be slow.
     */
    public PreparedStatement prepare(Connection connection) throws SQLException {
        PreparedStatement statement = connection.prepareStatement(jdbcSql());
        try {
            for (int i = 0; i < params.size(); i++) {
                statement.setObject(i + 1, params.get(i));
            }
            return statement;
        } catch (Throwable error) {
            statement.close();
            throw error;
        }
    }

    /**
     * The SQL with the placeholder {@code ?}, which JDBC needs. It differs from {@link #sql} only for Postgres.
     *
     * <p>Outside quotes, KayCue writes {@code $1}, {@code $2}, and so on in this order, each exactly once, and no other
     * {@code $} or {@code ?}. This method checks that, so it can never bind a value to the wrong place. Names in quotes
     * can contain anything, and stay the same.
     */
    public String jdbcSql() {
        if (dialect != Dialect.POSTGRES) {
            return sql;
        }
        StringBuilder out = new StringBuilder(sql.length());
        int count = 0;
        char quote = 0;
        for (int i = 0; i < sql.length(); i++) {
            char c = sql.charAt(i);
            if (quote != 0) {
                // A doubled quote inside a name ends the quotes and starts them again, which has the same effect.
                quote = c == quote ? 0 : quote;
            } else if (c == '"' || c == '\'') {
                quote = c;
            } else if (c == '$') {
                int end = i + 1;
                while (end < sql.length() && sql.charAt(end) >= '0' && sql.charAt(end) <= '9') {
                    end++;
                }
                count++;
                if (!sql.substring(i + 1, end).equals(Integer.toString(count))) {
                    throw new IllegalStateException("The SQL has an unexpected placeholder at " + i + ".");
                }
                out.append('?');
                i = end - 1;
                continue;
            } else if (c == '?') {
                throw new IllegalStateException("The SQL has an unexpected '?' at " + i + ".");
            }
            out.append(c);
        }
        if (quote != 0 || count != params.size()) {
            throw new IllegalStateException("The SQL has " + count + " placeholders for " + params.size() + " values.");
        }
        return out.toString();
    }
}
