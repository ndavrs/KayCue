using System.Globalization;
using System.Text;
using System.Text.Json;

namespace KayCue;

/// <summary>
/// Translates and analyzes the queries of one user. <see cref="KayCueTranslator.ForUser(IReadOnlyDictionary{string, AccessRule})"/>
/// creates it. All threads can share it.
/// </summary>
public sealed class UserQueries
{
    private readonly KayCueTranslator _translator;
    private readonly byte[] _access;
    private readonly int? _maxRows;

    internal UserQueries(KayCueTranslator translator, byte[] access, int? maxRows)
    {
        _translator = translator;
        _access = access;
        _maxRows = maxRows;
    }

    /// <summary>Translates a query.</summary>
    /// <exception cref="KqlException">The query has errors.</exception>
    /// <exception cref="KayCueConfigException">The dialect is not valid.</exception>
    public CompiledQuery Compile(string query, Dialect dialect)
    {
        var response = Send("compile", query, writer =>
        {
            writer.WriteString("dialect", Wire.Name(dialect));
            writer.WritePropertyName("maxRows");
            if (_maxRows is { } maxRows)
            {
                writer.WriteNumberValue(maxRows);
            }
            else
            {
                writer.WriteNullValue();
            }
        });
        if (response.TryGetProperty("diagnostics", out var diagnostics))
        {
            throw new KqlException(ReadList(diagnostics, ReadDiagnostic));
        }
        return new CompiledQuery(
            Text(response, "sql"),
            ReadList(response.GetProperty("params"), ReadParam),
            ReadList(response.GetProperty("columns"), ReadColumn),
            response.GetProperty("key") is { ValueKind: not JsonValueKind.Null } key ? ReadColumn(key) : null);
    }

    /// <summary>Returns the errors in a query, or an empty list.</summary>
    public IReadOnlyList<Diagnostic> Check(string query) =>
        ReadList(Send("check", query).GetProperty("diagnostics"), ReadDiagnostic);

    /// <summary>Suggests what can be typed at a string index.</summary>
    /// <exception cref="ArgumentOutOfRangeException"><paramref name="offset"/> is negative.</exception>
    public Completions Complete(string query, int offset)
    {
        ArgumentOutOfRangeException.ThrowIfNegative(offset);
        var response = Send("complete", query, writer => writer.WriteNumber("offset", offset));
        return new Completions(
            ReadSpan(response.GetProperty("replace")),
            ReadList(response.GetProperty("items"), item => new CompletionItem(
                Text(item, "label"), Text(item, "insertText"), Text(item, "kind"), Text(item, "detail"), Text(item, "documentation"))));
    }

    /// <summary>Describes the word at a string index, or returns null if there is nothing to describe.</summary>
    /// <exception cref="ArgumentOutOfRangeException"><paramref name="offset"/> is negative.</exception>
    public Hover? Hover(string query, int offset)
    {
        ArgumentOutOfRangeException.ThrowIfNegative(offset);
        var hover = Send("hover", query, writer => writer.WriteNumber("offset", offset)).GetProperty("hover");
        return hover.ValueKind == JsonValueKind.Null
            ? null
            : new Hover(ReadSpan(hover.GetProperty("span")), Text(hover, "title"), Text(hover, "documentation"));
    }

    internal void CheckAccess() => _translator.Send("checkAccess", WriteAccess);

    private JsonElement Send(string method, string query, Action<Utf8JsonWriter>? writeFields = null)
    {
        ArgumentNullException.ThrowIfNull(query);
        // Half of a surrogate pair is not valid text. This replaces it with one character, so offsets stay the same.
        var text = Encoding.UTF8.GetString(Encoding.UTF8.GetBytes(query));
        return _translator.Send(method, writer =>
        {
            WriteAccess(writer);
            writer.WriteString("query", text);
            writeFields?.Invoke(writer);
        });
    }

    private void WriteAccess(Utf8JsonWriter writer)
    {
        writer.WritePropertyName("access");
        writer.WriteRawValue(_access, skipInputValidation: true);
    }

    private static string Text(JsonElement element, string name) => element.GetProperty(name).GetString()!;

    private static IReadOnlyList<T> ReadList<T>(JsonElement array, Func<JsonElement, T> read) =>
        Array.AsReadOnly(array.EnumerateArray().Select(read).ToArray());

    private static ResultColumn ReadColumn(JsonElement column) =>
        new(Text(column, "name"), Enum.Parse<ColumnType>(Text(column, "type"), ignoreCase: true));

    private static TextSpan ReadSpan(JsonElement span) =>
        new(span.GetProperty("start").GetInt32(), span.GetProperty("end").GetInt32());

    private static Diagnostic ReadDiagnostic(JsonElement diagnostic) =>
        new(Text(diagnostic, "code"), Text(diagnostic, "message"), ReadSpan(diagnostic.GetProperty("span")));

    private static object ReadParam(JsonElement param) => param.ValueKind switch
    {
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        JsonValueKind.String => param.GetString()!,
        JsonValueKind.Number => param.GetDouble(),
        _ => long.Parse(Text(param, "bigInt"), NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture),
    };
}
