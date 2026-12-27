package kaycue;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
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
    private JsonElement key;

    /**
     * Sets the name in the database, one part at a time, such as {@code source("public", "events")}.
     * The default is the table's KQL name.
     */
    public synchronized Table source(String... parts) {
        source = Wire.strings(parts, "The source name of a table");
        return this;
    }

    /** Adds a column. The name must match the database exactly. */
    public Table column(String name, ColumnType type) {
        return add(name, type, new JsonObject());
    }

    /**
     * Adds a column that has another name in the database.
     *
     * @param name the name in KQL, which results and access rules also use
     * @param source the name in the database
     */
    public Table column(String name, ColumnType type, String source) {
        JsonObject options = new JsonObject();
        options.add("source", Wire.string(source, "The source name of the column '" + name + "'"));
        return add(name, type, options);
    }

    /**
     * Adds a {@code DATETIME} or {@code TIMESPAN} column that the database stores as an integer number of units. For a
     * {@code DATETIME}, the number counts from 1970-01-01 UTC. The name must match the database exactly.
     */
    public Table column(String name, ColumnType type, TimeUnit unit) {
        return add(name, type, unitOptions(name, unit));
    }

    /**
     * Adds a column that the database stores as an integer number of units, under another name.
     *
     * @param name the name in KQL, which results and access rules also use
     * @param source the name in the database
     */
    public Table column(String name, ColumnType type, TimeUnit unit, String source) {
        JsonObject options = unitOptions(name, unit);
        options.add("source", Wire.string(source, "The source name of the column '" + name + "'"));
        return add(name, type, options);
    }

    /** Adds a column that the database stores in another form. The name must match the database exactly. */
    public Table column(String name, ColumnType type, Storage storage) {
        return add(name, type, storageOptions(name, storage));
    }

    /**
     * Adds a column that the database stores in another form, under another name.
     *
     * @param name the name in KQL, which results and access rules also use
     * @param source the name in the database
     */
    public Table column(String name, ColumnType type, Storage storage, String source) {
        JsonObject options = storageOptions(name, storage);
        options.add("source", Wire.string(source, "The source name of the column '" + name + "'"));
        return add(name, type, options);
    }

    /**
     * Names the column that identifies a row, such as {@code id}. Results then have its value for every row, even if
     * the query drops the column. An access rule cannot hide it. {@link CompiledQuery#key} describes it.
     *
     * @param column the KQL name of a column
     */
    public synchronized Table key(String column) {
        key = Wire.string(column, "The key of a table");
        return this;
    }

    /**
     * Declares a path that the values of a {@code DYNAMIC} column usually have. This only helps
     * {@link UserQueries#complete} and {@link UserQueries#hover}, and changes no query.
     *
     * @param column the KQL name of a column that this table already has
     * @param path the path as in a query, but without the column, such as {@code exit.code} or {@code items[0].id}. An
     *     index stands for every element.
     * @param type the type of the value
     */
    public synchronized Table path(String column, String path, ColumnType type) {
        if (type == null) {
            throw new KayCueConfigException("The path '" + path + "' has no type.");
        }
        JsonArray pair = new JsonArray();
        pair.add(Wire.string(path, "A path"));
        pair.add(type.wireName);
        for (JsonElement element : columns) {
            JsonArray wire = element.getAsJsonArray();
            if (wire.get(0).getAsString().equals(column)) {
                if (wire.size() == 2) {
                    wire.add(new JsonObject());
                }
                JsonObject options = wire.get(2).getAsJsonObject();
                if (!options.has("paths")) {
                    options.add("paths", new JsonArray());
                }
                options.getAsJsonArray("paths").add(pair);
                return this;
            }
        }
        throw new KayCueConfigException("Add the column '" + column + "' before its paths.");
    }

    private static JsonObject unitOptions(String name, TimeUnit unit) {
        if (unit == null) {
            throw new KayCueConfigException("The unit of the column '" + name + "' is null.");
        }
        JsonObject options = new JsonObject();
        options.addProperty("unit", unit.wireName);
        return options;
    }

    private static JsonObject storageOptions(String name, Storage storage) {
        if (storage == null) {
            throw new KayCueConfigException("The storage of the column '" + name + "' is null.");
        }
        JsonObject options = new JsonObject();
        options.addProperty("storage", storage.wireName);
        return options;
    }

    private synchronized Table add(String name, ColumnType type, JsonObject options) {
        if (type == null) {
            throw new KayCueConfigException("The column '" + name + "' has no type.");
        }
        JsonArray column = new JsonArray();
        column.add(Wire.string(name, "A column name"));
        column.add(type.wireName);
        if (!options.isEmpty()) {
            column.add(options);
        }
        columns.add(column);
        return this;
    }

    synchronized JsonObject toWire(String name) {
        JsonObject table = new JsonObject();
        table.add("name", Wire.string(name, "A table name"));
        table.add("source", source == null ? Wire.strings(new String[] {name}, "A table name") : source.deepCopy());
        table.add("columns", columns.deepCopy());
        if (key != null) {
            table.add("key", key);
        }
        return table;
    }
}
