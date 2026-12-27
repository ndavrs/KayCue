package kaycue;

import com.google.gson.Gson;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import java.util.Optional;

/** Translates and analyzes the queries of one user. It is safe to use from several threads. */
public final class UserQueries {
    private static final Gson GSON = new Gson();

    private final KayCue kaycue;
    private final JsonArray access;
    private final JsonElement maxRows;

    UserQueries(KayCue kaycue, JsonArray access, JsonElement maxRows) {
        this.kaycue = kaycue;
        this.access = access;
        this.maxRows = maxRows;
    }

    /**
     * Translates a query.
     *
     * @throws KqlException if the query has errors
     */
    public CompiledQuery compile(String query, Dialect dialect) {
        Objects.requireNonNull(dialect, "dialect");
        JsonObject request = request("compile", query);
        request.addProperty("dialect", dialect.wireName);
        request.add("maxRows", maxRows);
        JsonObject response = kaycue.call(request);
        if (response.has("diagnostics")) {
            throw new KqlException(diagnostics(response));
        }
        List<Object> params = new ArrayList<>();
        for (JsonElement param : response.getAsJsonArray("params")) {
            params.add(param(param));
        }
        List<CompiledQuery.Column> columns = new ArrayList<>();
        for (JsonElement element : response.getAsJsonArray("columns")) {
            columns.add(column(element.getAsJsonObject()));
        }
        CompiledQuery.Column key = response.get("key").isJsonNull() ? null : column(response.getAsJsonObject("key"));
        return new CompiledQuery(dialect, response.get("sql").getAsString(), params, columns, key);
    }

    private static CompiledQuery.Column column(JsonObject column) {
        return new CompiledQuery.Column(column.get("name").getAsString(), ColumnType.fromName(column.get("type").getAsString()));
    }

    private static Object param(JsonElement param) {
        if (param.isJsonObject()) {
            return Long.valueOf(param.getAsJsonObject().get("bigInt").getAsString());
        }
        JsonPrimitive value = param.getAsJsonPrimitive();
        if (value.isBoolean()) {
            return value.getAsBoolean();
        }
        // Integers always arrive as bigInt, so every other number is a real, even if it is whole.
        return value.isNumber() ? (Object) value.getAsDouble() : value.getAsString();
    }

    /** Returns the errors in a query, or an empty list. */
    public List<Diagnostic> check(String query) {
        return diagnostics(kaycue.call(request("check", query)));
    }

    /**
     * Suggests what can be typed at a position.
     *
     * @param offset an index in the query. If it is after the end, the end is used.
     */
    public Completions complete(String query, int offset) {
        return GSON.fromJson(kaycue.call(request("complete", query, offset)), Completions.class);
    }

    /**
     * Describes the word at a position. The result is empty if there is nothing to describe.
     *
     * @param offset an index in the query
     */
    public Optional<Hover> hover(String query, int offset) {
        return Optional.ofNullable(GSON.fromJson(kaycue.call(request("hover", query, offset)).get("hover"), Hover.class));
    }

    private JsonObject request(String method, String query) {
        JsonObject request = KayCue.request(method, "access", access);
        request.addProperty("query", Wire.wellFormed(Objects.requireNonNull(query, "query")));
        return request;
    }

    private JsonObject request(String method, String query, int offset) {
        if (offset < 0) {
            throw new IllegalArgumentException("The offset cannot be negative.");
        }
        JsonObject request = request(method, query);
        request.addProperty("offset", offset);
        return request;
    }

    private static List<Diagnostic> diagnostics(JsonObject response) {
        return List.of(GSON.fromJson(response.get("diagnostics"), Diagnostic[].class));
    }
}
