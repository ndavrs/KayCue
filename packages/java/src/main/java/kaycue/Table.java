package kaycue;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;

/**
 * Describes one table of the database.
 *
 * <pre>{@code
 * new Table().source("public", "events").column("id", ColumnType.LONG).column("level", ColumnType.STRING)
 * }</pre>
 *
 * <p>The methods change this object and return it. A {@link KayCue} copies it, so later changes have no effect there.
 */
public final class Table {
    private JsonArray source;
    private final JsonArray columns = new JsonArray();

    /**
     * Sets the name in the database, one part at a time, such as {@code source("public", "events")}.
     * The default is the table's KQL name.
     */
    public synchronized Table source(String... parts) {
        source = Wire.strings(parts, "The source name of a table");
        return this;
    }

    /** Adds a column. The name must match the database exactly. */
    public synchronized Table column(String name, ColumnType type) {
        columns.add(wireColumn(name, type));
        return this;
    }

    /**
     * Adds a {@code DATETIME} or {@code TIMESPAN} column that the database stores as an integer number of units. For a
     * {@code DATETIME}, the number counts from 1970-01-01 UTC. The name must match the database exactly.
     */
    public synchronized Table column(String name, ColumnType type, TimeUnit unit) {
        JsonArray column = wireColumn(name, type);
        if (unit == null) {
            throw new KayCueConfigException("The unit of the column '" + name + "' is null.");
        }
        JsonObject options = new JsonObject();
        options.addProperty("unit", unit.wireName);
        column.add(options);
        columns.add(column);
        return this;
    }

    private static JsonArray wireColumn(String name, ColumnType type) {
        if (type == null) {
            throw new KayCueConfigException("The column '" + name + "' has no type.");
        }
        JsonArray column = new JsonArray();
        column.add(Wire.string(name, "A column name"));
        column.add(type.wireName);
        return column;
    }

    synchronized JsonObject toWire(String name) {
        JsonObject table = new JsonObject();
        table.add("name", Wire.string(name, "A table name"));
        table.add("source", source == null ? Wire.strings(new String[] {name}, "A table name") : source.deepCopy());
        table.add("columns", columns.deepCopy());
        return table;
    }
}
