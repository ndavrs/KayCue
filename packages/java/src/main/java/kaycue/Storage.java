package kaycue;

/** A form in which the database stores the values of a column, if it is not the usual type. */
public enum Storage {
    /** A {@code BOOL} as the text {@code true} or {@code false}. */
    TEXT("text");

    final String wireName;

    Storage(String wireName) {
        this.wireName = wireName;
    }

    /** Finds a form by its name, such as {@code text}. */
    public static Storage fromName(String name) {
        for (Storage storage : values()) {
            if (storage.wireName.equals(name)) {
                return storage;
            }
        }
        throw new KayCueConfigException("Unknown storage '" + name + "'. Use text.");
    }
}
