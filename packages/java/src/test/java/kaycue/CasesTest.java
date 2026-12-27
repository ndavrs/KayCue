package kaycue;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;

import com.google.gson.Gson;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import java.math.BigInteger;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Stream;
import java.util.stream.StreamSupport;
import org.junit.jupiter.api.DynamicTest;
import org.junit.jupiter.api.TestFactory;

/**
 * Runs the cases that every language wrapper shares through this package's public API. Each case is a message to the
 * core and its response, as described in PROTOCOL.md.
 */
class CasesTest {
    /** This package rejects these before it calls the core, so its messages are its own. */
    private static final Set<String> CHECKED_HERE =
            Set.of("an unknown dialect", "rejects a filter without conditions", "rejects an unknown column type",
                    "rejects an unknown unit", "rejects an unknown storage");

    /** The methods of {@link Table} cannot express these mistakes. */
    private static final Set<String> IMPOSSIBLE =
            Set.of("rejects an unknown column option", "rejects a unit together with a storage");

    private static KayCue shared;

    @TestFactory
    Stream<DynamicTest> cases() throws Exception {
        JsonObject file = JsonParser.parseString(Files.readString(Path.of("../../crates/kaycue-wasm/cases.json"))).getAsJsonObject();
        shared = new KayCue(toSchema(file.getAsJsonArray("tables")));
        assertFalse(file.getAsJsonArray("cases").isEmpty());
        return stream(file.getAsJsonArray("cases")).map(JsonElement::getAsJsonObject)
                .filter(c -> !IMPOSSIBLE.contains(c.get("name").getAsString()))
                .map(c -> DynamicTest.dynamicTest(c.get("name").getAsString(), () -> run(c)));
    }

    private static void run(JsonObject test) {
        JsonObject request = test.getAsJsonObject("request");
        JsonObject response = test.getAsJsonObject("response");
        if (response.has("configError")) {
            KayCueConfigException error = assertThrows(KayCueConfigException.class, () -> send(request));
            if (!CHECKED_HERE.contains(test.get("name").getAsString())) {
                assertEquals(response.get("configError").getAsString(), error.getMessage());
            }
        } else {
            assertEquals(response, send(request));
        }
    }

    /** Calls the public API, and turns the result back into a message. */
    private static JsonObject send(JsonObject request) {
        String method = request.get("method").getAsString();
        JsonObject response = new JsonObject();
        if (method.equals("setSchema")) {
            new KayCue(toSchema(request.getAsJsonArray("tables")));
            return response;
        }
        if (method.equals("sessionSetup")) {
            response.addProperty("sql", shared.sessionSetup(Dialect.fromName(request.get("dialect").getAsString())));
            return response;
        }
        Map<String, Access> access = toAccess(request.getAsJsonArray("access"));
        JsonElement maxRows = request.get("maxRows");
        UserQueries user =
                maxRows == null || maxRows.isJsonNull() ? shared.forUser(access) : shared.forUser(access, maxRows.getAsLong());
        String query = method.equals("checkAccess") ? null : request.get("query").getAsString();
        switch (method) {
            case "checkAccess" -> {}
            case "compile" -> {
                try {
                    return toJson(user.compile(query, Dialect.fromName(request.get("dialect").getAsString())));
                } catch (KqlException error) {
                    response.add("diagnostics", GSON.toJsonTree(error.diagnostics()));
                }
            }
            case "check" -> response.add("diagnostics", GSON.toJsonTree(user.check(query)));
            case "complete" -> {
                return GSON.toJsonTree(user.complete(query, request.get("offset").getAsInt())).getAsJsonObject();
            }
            case "hover" -> response.add("hover", GSON.toJsonTree(user.hover(query, request.get("offset").getAsInt()).orElse(null)));
            default -> throw new AssertionError("This test does not support the method '" + method + "'.");
        }
        return response;
    }

    private static final Gson GSON = new Gson();

    private static JsonObject toJson(CompiledQuery query) {
        JsonObject json = new JsonObject();
        json.addProperty("sql", query.sql());
        JsonArray params = new JsonArray();
        for (Object param : query.params()) {
            if (param instanceof Long integer) {
                JsonObject wire = new JsonObject();
                wire.addProperty("bigInt", integer.toString());
                params.add(wire);
            } else {
                params.add(param instanceof Double real ? new JsonPrimitive(real)
                        : param instanceof Boolean bool ? new JsonPrimitive(bool) : new JsonPrimitive((String) param));
            }
        }
        json.add("params", params);
        JsonArray columns = new JsonArray();
        query.columns().forEach(column -> columns.add(toJson(column)));
        json.add("columns", columns);
        json.add("key", query.key() == null ? JsonNull.INSTANCE : toJson(query.key()));
        return json;
    }

    private static JsonObject toJson(CompiledQuery.Column column) {
        JsonObject wire = new JsonObject();
        wire.addProperty("name", column.name());
        wire.addProperty("type", column.type().wireName);
        return wire;
    }

    private static Map<String, Table> toSchema(JsonArray tables) {
        Map<String, Table> schema = new LinkedHashMap<>();
        for (JsonElement element : tables) {
            JsonObject wire = element.getAsJsonObject();
            Table table = new Table().source(strings(wire.getAsJsonArray("source")));
            for (JsonElement item : wire.getAsJsonArray("columns")) {
                JsonArray column = item.getAsJsonArray();
                String name = column.get(0).getAsString();
                ColumnType type = ColumnType.fromName(column.get(1).getAsString());
                if (column.size() == 2) {
                    table.column(name, type);
                } else {
                    JsonObject options = column.get(2).getAsJsonObject();
                    TimeUnit unit = options.has("unit") ? TimeUnit.fromName(options.get("unit").getAsString()) : null;
                    String source = options.has("source") ? options.get("source").getAsString() : null;
                    if (options.has("storage")) {
                        Storage storage = Storage.fromName(options.get("storage").getAsString());
                        if (source == null) {
                            table.column(name, type, storage);
                        } else {
                            table.column(name, type, storage, source);
                        }
                    } else if (source == null && unit == null) {
                        table.column(name, type);
                    } else if (source == null) {
                        table.column(name, type, unit);
                    } else if (unit == null) {
                        table.column(name, type, source);
                    } else {
                        table.column(name, type, unit, source);
                    }
                    if (options.has("paths")) {
                        for (JsonElement path : options.getAsJsonArray("paths")) {
                            JsonArray pair = path.getAsJsonArray();
                            table.path(name, pair.get(0).getAsString(), ColumnType.fromName(pair.get(1).getAsString()));
                        }
                    }
                }
            }
            if (wire.has("key")) {
                table.key(wire.get("key").getAsString());
            }
            schema.put(wire.get("name").getAsString(), table);
        }
        return schema;
    }

    private static Map<String, Access> toAccess(JsonArray rules) {
        Map<String, Access> access = new LinkedHashMap<>();
        for (JsonElement element : rules) {
            JsonObject wire = element.getAsJsonObject();
            Access rule = wire.get("rows").isJsonObject() ? toWhere(wire.getAsJsonObject("rows").getAsJsonArray("where")) : allRows(wire);
            access.put(wire.get("table").getAsString(), rule.hide(strings(wire.getAsJsonArray("hide"))));
        }
        return access;
    }

    private static Access allRows(JsonObject rule) {
        assertEquals("all", rule.get("rows").getAsString());
        return Access.allRows();
    }

    private static Access toWhere(JsonArray conditions) {
        Access rule = null;
        for (JsonElement element : conditions) {
            String column = element.getAsJsonObject().get("column").getAsString();
            JsonObject test = element.getAsJsonObject().getAsJsonObject("test");
            if (test.has("in")) {
                List<Object> values = new ArrayList<>();
                test.getAsJsonArray("in").forEach(v -> values.add(toValue(v.getAsJsonObject())));
                rule = rule == null ? Access.whereIn(column, values) : rule.andIn(column, values);
            } else {
                Object value = toValue(test.getAsJsonObject("equals"));
                rule = rule == null ? Access.where(column, value) : rule.and(column, value);
            }
        }
        return rule == null ? Access.where(Map.of()) : rule;
    }

    private static Object toValue(JsonObject value) {
        String kind = value.keySet().iterator().next();
        return switch (kind) {
            case "bigInt" -> new BigInteger(value.get(kind).getAsString());
            case "number" -> value.get(kind).getAsDouble();
            case "bool" -> value.get(kind).getAsBoolean();
            case "string" -> value.get(kind).getAsString();
            default -> throw new AssertionError("This test does not support the value '" + kind + "'.");
        };
    }

    private static String[] strings(JsonArray array) {
        return stream(array).map(JsonElement::getAsString).toArray(String[]::new);
    }

    private static Stream<JsonElement> stream(JsonArray array) {
        return StreamSupport.stream(array.spliterator(), false);
    }
}
