package kaycue;

/** The type of a column. */
public enum ColumnType {
    BOOL("bool"),
    LONG("long"),
    REAL("real"),
    STRING("string"),
    DATETIME("datetime"),
    /** A duration. A column of a {@link Table} needs a {@link TimeUnit}. Results contain a whole number of microseconds. */
    TIMESPAN("timespan"),
    /** A JSON value. Results contain it as JSON text. */
    DYNAMIC("dynamic");

    final String wireName;

    ColumnType(String wireName) {
        this.wireName = wireName;
    }

    /** Finds a type by its KQL name, such as {@code long}. */
    public static ColumnType fromName(String name) {
        for (ColumnType type : values()) {
            if (type.wireName.equals(name)) {
                return type;
            }
        }
        throw new KayCueConfigException("Unknown column type '" + name + "'. Use bool, long, real, string, datetime, timespan, or dynamic.");
    }
}
