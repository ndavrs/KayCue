package kaycue;

/** The unit of a datetime or timespan that the database stores as an integer. */
public enum TimeUnit {
    SECONDS("seconds"),
    MILLISECONDS("milliseconds"),
    MICROSECONDS("microseconds");

    final String wireName;

    TimeUnit(String wireName) {
        this.wireName = wireName;
    }

    /** Finds a unit by its name, such as {@code milliseconds}. */
    public static TimeUnit fromName(String name) {
        for (TimeUnit unit : values()) {
            if (unit.wireName.equals(name)) {
                return unit;
            }
        }
        throw new KayCueConfigException("Unknown time unit '" + name + "'. Use seconds, milliseconds, or microseconds.");
    }
}
