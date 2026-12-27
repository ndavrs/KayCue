namespace KayCue;

/// <summary>A range of string indexes, from <c>Start</c> up to but not including <c>End</c>.</summary>
/// <param name="Start">The index of the first character.</param>
/// <param name="End">The index after the last character.</param>
public readonly record struct TextSpan(int Start, int End);

/// <summary>An error in a query.</summary>
/// <param name="Code">A stable identifier, such as <c>unknown_column</c>.</param>
/// <param name="Message">An explanation for the person who wrote the query.</param>
/// <param name="Span">The text to underline.</param>
public sealed record Diagnostic(string Code, string Message, TextSpan Span);

/// <summary>A column of a query result.</summary>
/// <param name="Name">The name of the column.</param>
/// <param name="Type">The KQL type of the column.</param>
public sealed record ResultColumn(string Name, ColumnType Type);

/// <summary>A query that is ready for a database driver.</summary>
/// <param name="Sql">The SQL text. Postgres uses <c>$1</c> for parameters, and MySQL and SQLite use <c>?</c>.</param>
/// <param name="Params">The values to bind, in order. Each is a bool, long, double, or string.</param>
/// <param name="Columns">The columns of the result, in order.</param>
/// <param name="Key">
/// The column that identifies the table row behind each result row. The database returns it as one more column after
/// <paramref name="Columns"/>, and the user did not ask for it, so do not show it. Its name can differ between queries. It
/// is null if the table has no key, and after <c>summarize</c>, <c>distinct</c>, and <c>count</c>.
/// </param>
public sealed record CompiledQuery(
    string Sql,
    IReadOnlyList<object> Params,
    IReadOnlyList<ResultColumn> Columns,
    ResultColumn? Key = null);

/// <summary>A suggestion for an editor.</summary>
/// <param name="Label">The name to show.</param>
/// <param name="InsertText">The text to insert, which has quotes if the name needs them.</param>
/// <param name="Kind"><c>table</c>, <c>column</c>, <c>operator</c>, <c>function</c>, <c>aggregate</c>, or <c>keyword</c>.</param>
/// <param name="Detail">A short description, such as the type of a column.</param>
/// <param name="Documentation">A longer description, which can be empty.</param>
public sealed record CompletionItem(string Label, string InsertText, string Kind, string Detail, string Documentation);

/// <summary>The suggestions at one position.</summary>
/// <param name="Replace">The text that the chosen item replaces.</param>
/// <param name="Items">The suggestions.</param>
public sealed record Completions(TextSpan Replace, IReadOnlyList<CompletionItem> Items);

/// <summary>A description of a word in a query.</summary>
/// <param name="Span">The position of the word.</param>
/// <param name="Title">A short description, such as <c>name: string</c>.</param>
/// <param name="Documentation">A longer description, which can be empty.</param>
public sealed record Hover(TextSpan Span, string Title, string Documentation);
