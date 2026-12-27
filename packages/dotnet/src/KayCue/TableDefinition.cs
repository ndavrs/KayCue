using System.Runtime.CompilerServices;
using System.Text.Json;

namespace KayCue;

/// <summary>A database that KayCue can generate SQL for.</summary>
public enum Dialect
{
    /// <summary>PostgreSQL.</summary>
    Postgres = 1,

    /// <summary>MySQL.</summary>
    MySql,

    /// <summary>SQLite.</summary>
    Sqlite,
}

/// <summary>The KQL type of a column.</summary>
public enum ColumnType
{
    /// <summary>A Boolean.</summary>
    Bool = 1,

    /// <summary>A 64-bit integer.</summary>
    Long,

    /// <summary>A 64-bit floating-point number.</summary>
    Real,

    /// <summary>Text.</summary>
    String,

    /// <summary>A point in time.</summary>
    DateTime,

    /// <summary>
    /// A duration. A table column of this type needs a <see cref="TimeUnit"/>. Query results contain a whole number of
    /// microseconds.
    /// </summary>
    TimeSpan,

    /// <summary>A JSON value. Query results contain it as JSON text.</summary>
    Dynamic,
}

/// <summary>The unit of a datetime or timespan that the database stores as an integer.</summary>
public enum TimeUnit
{
    /// <summary>Whole seconds.</summary>
    Seconds = 1,

    /// <summary>Whole milliseconds.</summary>
    Milliseconds,

    /// <summary>Whole microseconds.</summary>
    Microseconds,
}

/// <summary>A form in which the database stores the values of a column, if it is not the usual type.</summary>
public enum Storage
{
    /// <summary>A Boolean as the text <c>true</c> or <c>false</c>.</summary>
    Text = 1,
}

/// <summary>
/// Describes a column of a table. Tuples such as <c>("id", ColumnType.Long)</c> and
/// <c>("ts", ColumnType.DateTime, TimeUnit.Milliseconds)</c> convert to this type implicitly.
/// </summary>
/// <param name="Name">The KQL name. Without a <paramref name="Source"/>, it must match the database exactly.</param>
/// <param name="Type">The KQL type.</param>
/// <param name="Unit">
/// Means that the database stores a datetime or timespan as an integer number of units. For a datetime, the number
/// counts from 1970-01-01 UTC. If it is null, the column has the database's own type.
/// </param>
/// <param name="Source">
/// The name in the database. If it is null, it is the same as the KQL name. Access rules always use the KQL name.
/// </param>
/// <param name="Paths">
/// Paths that the values of a dynamic column usually have, and their types. A path is written as in a query, but without
/// the column, such as <c>exit.code</c> or <c>items[0].id</c>. An index stands for every element. This only helps
/// <see cref="UserQueries.Complete"/> and <see cref="UserQueries.Hover"/>, and changes no query.
/// </param>
/// <param name="Storage">
/// Means that the database stores the column in another form, such as a Boolean as text. If it is null, the column has
/// the database's own type.
/// </param>
public readonly record struct ColumnDefinition(
    string Name,
    ColumnType Type,
    TimeUnit? Unit = null,
    string? Source = null,
    IEnumerable<KeyValuePair<string, ColumnType>>? Paths = null,
    Storage? Storage = null)
{
    /// <summary>Describes a column that has the database's own type.</summary>
    public static implicit operator ColumnDefinition((string Name, ColumnType Type) column) => new(column.Name, column.Type);

    /// <summary>Describes a column that the database stores as an integer number of units.</summary>
    public static implicit operator ColumnDefinition((string Name, ColumnType Type, TimeUnit Unit) column) =>
        new(column.Name, column.Type, column.Unit);
}

/// <summary>Describes a table that users can query. It cannot be changed after it is created.</summary>
public sealed class TableDefinition
{
    private readonly ColumnDefinition[] _columns;
    private readonly string[]? _source;
    private readonly string? _key;

    /// <summary>Describes a table.</summary>
    /// <param name="columns">The columns, in order. The names must match the database exactly.</param>
    /// <param name="source">
    /// The name in the database, such as <c>["public", "events"]</c>. The default is the table's KQL name.
    /// </param>
    /// <param name="key">
    /// The column that identifies a row, such as <c>id</c>. Results then have its value for every row, even if the query
    /// drops the column. An access rule cannot hide it. <see cref="CompiledQuery.Key"/> describes it.
    /// </param>
    /// <exception cref="KayCueConfigException">A list or a name is null.</exception>
    public TableDefinition(IEnumerable<(string Name, ColumnType Type)> columns, IEnumerable<string>? source = null, string? key = null)
        : this(columns?.Select(column => (ColumnDefinition)column)!, source, key)
    {
    }

    /// <summary>Describes a table that has columns with a unit or a source.</summary>
    /// <param name="columns">The columns, in order. The names must match the database exactly.</param>
    /// <param name="source">
    /// The name in the database, such as <c>["public", "events"]</c>. The default is the table's KQL name.
    /// </param>
    /// <param name="key">
    /// The column that identifies a row, such as <c>id</c>. Results then have its value for every row, even if the query
    /// drops the column. An access rule cannot hide it. <see cref="CompiledQuery.Key"/> describes it.
    /// </param>
    /// <exception cref="KayCueConfigException">A list or a name is null.</exception>
    // Lets a list mix tuples and `new(...)`, because both constructors would otherwise fit some lists.
    [OverloadResolutionPriority(1)]
    public TableDefinition(IEnumerable<ColumnDefinition> columns, IEnumerable<string>? source = null, string? key = null)
    {
        _columns = [.. Wire.Copy(columns, "The list of columns").Select(c => c with { Paths = c.Paths?.ToArray() })];
        _source = source?.ToArray();
        _key = key;
        if (key is not null)
        {
            Wire.Text(key, "The key of a table");
        }
        foreach (var column in _columns)
        {
            foreach (var (path, _) in column.Paths ?? [])
            {
                Wire.Text(path, "A path of a column");
            }
            Wire.Text(column.Name, "The name of a column");
            if (column.Source is not null)
            {
                Wire.Text(column.Source, "The source of a column");
            }
        }
        foreach (var part in _source ?? [])
        {
            Wire.Text(part, "A part of 'source'");
        }
    }

    internal void Write(Utf8JsonWriter writer, string name)
    {
        writer.WriteStartObject();
        writer.WriteString("name", name);
        writer.WriteStrings("source", _source ?? [name]);
        writer.WriteStartArray("columns");
        foreach (var (column, type, unit, columnSource, paths, storage) in _columns)
        {
            writer.WriteStartArray();
            writer.WriteStringValue(column);
            writer.WriteStringValue(Wire.Name(type));
            if (unit is not null || columnSource is not null || paths is not null || storage is not null)
            {
                writer.WriteStartObject();
                if (unit is { } value)
                {
                    writer.WriteString("unit", Wire.Name(value));
                }
                if (storage is { } form)
                {
                    writer.WriteString("storage", Wire.Name(form));
                }
                if (columnSource is not null)
                {
                    writer.WriteString("source", columnSource);
                }
                if (paths is not null)
                {
                    writer.WriteStartArray("paths");
                    foreach (var (path, pathType) in paths)
                    {
                        writer.WriteStartArray();
                        writer.WriteStringValue(path);
                        writer.WriteStringValue(Wire.Name(pathType));
                        writer.WriteEndArray();
                    }
                    writer.WriteEndArray();
                }
                writer.WriteEndObject();
            }
            writer.WriteEndArray();
        }
        writer.WriteEndArray();
        if (_key is not null)
        {
            writer.WriteString("key", _key);
        }
        writer.WriteEndObject();
    }
}
