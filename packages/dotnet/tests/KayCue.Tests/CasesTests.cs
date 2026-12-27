using System.Text.Json;

namespace KayCue.Tests;

/// <summary>
/// Runs the cases that every language wrapper shares through this package's public API.
/// Each case is a message to the core and its response, as described in PROTOCOL.md.
/// </summary>
public class CasesTests
{
    private static readonly JsonElement File =
        JsonElement.Parse(System.IO.File.ReadAllBytes(Path.Combine(AppContext.BaseDirectory, "cases.json")));

    private static readonly KayCueTranslator Shared = new(ToSchema(File.GetProperty("tables")));

    public static TheoryData<string> Names() =>
        // A ColumnDefinition has only the options that exist, so it cannot express this mistake.
        [.. File.GetProperty("cases").EnumerateArray().Select(c => c.GetProperty("name").GetString()!)
            .Where(name => name != "rejects an unknown column option")];

    [Theory]
    [MemberData(nameof(Names))]
    public void SharedCase(string name)
    {
        var item = File.GetProperty("cases").EnumerateArray().Single(c => c.GetProperty("name").GetString() == name);
        var actual = JsonSerializer.SerializeToElement(Send(item.GetProperty("request")));
        var expected = item.GetProperty("response");
        if (expected.TryGetProperty("configError", out _) && name is "rejects a filter without conditions"
            or "an unknown dialect" or "rejects an unknown column type")
        {
            // This package has its own message for the first, and enums for the others.
            Assert.True(actual.TryGetProperty("configError", out _), actual.ToString());
            return;
        }
        Assert.True(JsonElement.DeepEquals(expected, actual), $"Expected {expected}\nActual {actual}");
    }

    private static object Send(JsonElement request)
    {
        try
        {
            return Run(request);
        }
        catch (KayCueConfigException e)
        {
            return new { configError = e.Message };
        }
        catch (KqlException e)
        {
            return new { diagnostics = e.Diagnostics.Select(FromDiagnostic) };
        }
    }

    private static object Run(JsonElement request)
    {
        string Text(string name) => request.GetProperty(name).GetString()!;
        UserQueries User()
        {
            var access = request.GetProperty("access").EnumerateArray()
                .ToDictionary(rule => rule.GetProperty("table").GetString()!, ToRule);
            return request.TryGetProperty("maxRows", out var maxRows) && maxRows.ValueKind != JsonValueKind.Null
                ? Shared.ForUser(access, maxRows.GetInt32())
                : Shared.ForUser(access);
        }

        switch (Text("method"))
        {
            case "setSchema":
                _ = new KayCueTranslator(ToSchema(request.GetProperty("tables")));
                return new { };
            case "checkAccess":
                User();
                return new { };
            case "sessionSetup":
                return new { sql = Shared.SessionSetup(ToEnum<Dialect>(Text("dialect"))) };
            case "compile":
                var compiled = User().Compile(Text("query"), ToEnum<Dialect>(Text("dialect")));
                return new
                {
                    sql = compiled.Sql,
                    @params = compiled.Params.Select(p => p is long v ? new { bigInt = v.ToString() } : p),
                    columns = compiled.Columns.Select(FromColumn),
                    key = compiled.Key is null ? null : FromColumn(compiled.Key),
                };
            case "check":
                return new { diagnostics = User().Check(Text("query")).Select(FromDiagnostic) };
            case "complete":
                var completions = User().Complete(Text("query"), request.GetProperty("offset").GetInt32());
                return new
                {
                    replace = FromSpan(completions.Replace),
                    items = completions.Items.Select(i => new
                    {
                        label = i.Label,
                        insertText = i.InsertText,
                        kind = i.Kind,
                        detail = i.Detail,
                        documentation = i.Documentation,
                    }),
                };
            case "hover":
                var hover = User().Hover(Text("query"), request.GetProperty("offset").GetInt32());
                return new
                {
                    hover = hover is null
                        ? null
                        : new { span = FromSpan(hover.Span), title = hover.Title, documentation = hover.Documentation },
                };
            default:
                throw new NotSupportedException($"This test does not support the method '{Text("method")}'.");
        }
    }

    private static object FromColumn(ResultColumn c) => new { name = c.Name, type = c.Type.ToString().ToLowerInvariant() };

    private static object FromSpan(TextSpan span) => new { start = span.Start, end = span.End };

    private static object FromDiagnostic(Diagnostic d) => new { code = d.Code, message = d.Message, span = FromSpan(d.Span) };

    private static Dictionary<string, TableDefinition> ToSchema(JsonElement tables) =>
        tables.EnumerateArray().ToDictionary(
            t => t.GetProperty("name").GetString()!,
            t => new TableDefinition(
                t.GetProperty("columns").EnumerateArray().Select(ToColumn),
                t.GetProperty("source").EnumerateArray().Select(p => p.GetString()!),
                t.TryGetProperty("key", out var key) ? key.GetString() : null));

    private static ColumnDefinition ToColumn(JsonElement column)
    {
        string? Option(string name) =>
            column.GetArrayLength() == 3 && column[2].TryGetProperty(name, out var value) ? value.GetString() : null;
        return new(
            column[0].GetString()!,
            ToEnum<ColumnType>(column[1].GetString()!),
            Option("unit") is { } unit ? ToEnum<TimeUnit>(unit) : null,
            Option("source"),
            column.GetArrayLength() == 3 && column[2].TryGetProperty("paths", out var paths)
                ? paths.EnumerateArray().Select(p => KeyValuePair.Create(p[0].GetString()!, ToEnum<ColumnType>(p[1].GetString()!)))
                : null,
            Option("storage") is { } storage ? ToEnum<Storage>(storage) : null);
    }

    /// <summary>A name that the enum does not have becomes an undefined member, which is this mistake in C#.</summary>
    private static T ToEnum<T>(string name) where T : struct, Enum =>
        Enum.TryParse<T>(name, ignoreCase: true, out var value) ? value : (T)Enum.ToObject(typeof(T), 99);

    private static AccessRule ToRule(JsonElement rule)
    {
        var hide = rule.GetProperty("hide").EnumerateArray().Select(c => c.GetString()!);
        var rows = rule.GetProperty("rows");
        return rows.ValueKind == JsonValueKind.String && rows.GetString() == "all"
            ? AccessRule.AllRows(hide)
            : AccessRule.Where(rows.GetProperty("where").EnumerateArray().Select(ToCondition), hide);
    }

    private static (string, FilterValue) ToCondition(JsonElement condition)
    {
        var test = condition.GetProperty("test").EnumerateObject().Single();
        return (condition.GetProperty("column").GetString()!, test.Name switch
        {
            "equals" => ToValue(test.Value),
            "in" => FilterValue.AnyOf(test.Value.EnumerateArray().Select(ToValue)),
            _ => throw new NotSupportedException(test.Name),
        });
    }

    private static FilterValue ToValue(JsonElement value)
    {
        var (kind, content) = value.EnumerateObject().Select(p => (p.Name, p.Value)).Single();
        return kind switch
        {
            "bool" => content.GetBoolean(),
            "number" => content.GetDouble(),
            "string" => content.GetString()!,
            // A ulong can hold the shared case that does not fit in a long.
            "bigInt" => ulong.Parse(content.GetString()!),
            _ => throw new NotSupportedException(kind),
        };
    }
}
