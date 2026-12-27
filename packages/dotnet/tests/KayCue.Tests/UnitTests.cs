using Microsoft.CSharp.RuntimeBinder;

namespace KayCue.Tests;

public class UnitTests
{
    private static readonly KayCueTranslator KayCue = new(new Dictionary<string, TableDefinition>
    {
        ["Events"] = new(
            [
                ("tenant", ColumnType.Long), ("id", ColumnType.Long), ("name", ColumnType.String),
                ("ts", ColumnType.DateTime), ("v", ColumnType.Real), ("ok", ColumnType.Bool),
            ],
            source: ["app", "events"]),
        ["Secrets"] = new([("key", ColumnType.String)]),
    });

    private static readonly AccessRule Rule = AccessRule.Where([("tenant", 42)], hide: ["tenant"]);
    private static readonly UserQueries User = ForUser(Rule);

    private static UserQueries ForUser(AccessRule rule) =>
        KayCue.ForUser(new Dictionary<string, AccessRule> { ["Events"] = rule });

    private static IReadOnlyList<object> Params(params (string, FilterValue)[] conditions) =>
        ForUser(AccessRule.Where(conditions)).Compile("Events", Dialect.Postgres).Params;

    private static KayCueConfigException Rejects(Func<object> action) => Assert.Throws<KayCueConfigException>(action);

    [Fact]
    public void CompilesAQuery()
    {
        var query = User.Compile(
            "Events | where id == 9007199254740993 and v > 1.5 and ok == true | project id", Dialect.Postgres);
        Assert.Matches("""^SELECT c1 AS "id" FROM .*"app"\."events".*\$4""", query.Sql);
        Assert.Equal<object>([42L, 9007199254740993L, 1.5, true], query.Params);
        Assert.Equal([new ResultColumn("id", ColumnType.Long)], query.Columns);
        Assert.Matches(@"`app`\.`events`.*\?", User.Compile("Events", Dialect.MySql).Sql);
        // SQLite has no Boolean type, so it becomes an integer.
        Assert.Equal<object>([42L, 1L], User.Compile("Events | where ok == true", Dialect.Sqlite).Params);
        var timespan = User.Compile("Events | project d = ts - ts", Dialect.Postgres).Columns;
        Assert.Equal([new ResultColumn("d", ColumnType.TimeSpan)], timespan);
    }

    [Fact]
    public void ParamsKeepTheirTypeAndAllDigits()
    {
        // A whole number for a real column stays a double.
        Assert.Equal<object>([42L, 3.0], User.Compile("Events | where v == 3.0", Dialect.Postgres).Params);
        Assert.Equal<object>(
            [long.MaxValue, long.MinValue],
            Params(("tenant", FilterValue.AnyOf([long.MaxValue, long.MinValue]))));
        // Two numbers that System.Text.Json writes in different ways.
        Assert.Equal<object>([1e300, 5e-324], Params(("v", 1e300), ("v", double.Epsilon)));
    }

    [Fact]
    public void MaxRowsLimitsTheResult()
    {
        var tables = new Dictionary<string, AccessRule> { ["Events"] = Rule };
        Assert.Equal<object>([42L, 10L], KayCue.ForUser(tables, maxRows: 10).Compile("Events", Dialect.MySql).Params);
        Assert.Equal<object>([42L, 0L], KayCue.ForUser(tables, maxRows: 0).Compile("Events", Dialect.MySql).Params);
        Rejects(() => KayCue.ForUser(tables, maxRows: -1));
    }

    [Fact]
    public void ReportsErrorsWithStringIndexes()
    {
        const string query = "Events | where name == '😀' and nope == 1";
        var error = Assert.Throws<KqlException>(() => User.Compile(query, Dialect.Postgres));
        var diagnostic = Assert.Single(error.Diagnostics);
        Assert.Equal("unknown_column", diagnostic.Code);
        Assert.Equal(error.Message, diagnostic.Message);
        Assert.Equal("nope", query[diagnostic.Span.Start..diagnostic.Span.End]);
        Assert.Empty(User.Check("Events"));
        Assert.Equal([diagnostic], User.Check(query));
    }

    [Fact]
    public void CompletesAndDescribesWordsAfterASurrogatePair()
    {
        const string query = "Events | where name == '😀' and na";
        var (replace, items) = User.Complete(query, query.Length);
        Assert.Equal("na", query[replace.Start..replace.End]);
        Assert.Equal([new CompletionItem("name", "name", "column", "string", "")], items);
        Assert.Equal("name: string", User.Hover(query + "me", query.Length)!.Title);
    }

    [Fact]
    public void AcceptsAnOffsetPastTheEnd()
    {
        Assert.Null(User.Hover("Events | ", 100));
        Assert.Equal(User.Complete("Events | ", 9).Items, User.Complete("Events | ", int.MaxValue).Items);
        Assert.Throws<ArgumentOutOfRangeException>(() => User.Complete("Events", -1));
        Assert.Throws<ArgumentOutOfRangeException>(() => User.Hover("Events", -1));
    }

    [Fact]
    public void HidesTablesWithoutARuleAndHiddenColumns()
    {
        Assert.Equal("unknown_table", User.Check("Secrets")[0].Code);
        Assert.Equal("unknown_column", User.Check("Events | project tenant")[0].Code);
        Assert.Equal(["Events"], User.Complete("", 0).Items.Select(i => i.Label));
        var nothing = KayCue.ForUser(new Dictionary<string, AccessRule>());
        Assert.Equal("unknown_table", nothing.Check("Events")[0].Code);
    }

    [Fact]
    public void AMistakeInAnAccessRuleNeverAllowsMoreRows()
    {
        string noText = null!;
        int? noNumber = null;
        Rejects(() => ForUser(null!));
        Rejects(() => ForUser(default!));
        Rejects(() => KayCue.ForUser(null!));
        Rejects(() => KayCue.ForUser(null!, 1));
        Rejects(() => KayCue.ForUser(new Dictionary<string, AccessRule> { ["Typo"] = AccessRule.AllRows() }));
        Rejects(() => KayCue.ForUser(new Dictionary<string, AccessRule> { ["Eve\ud800nts"] = AccessRule.AllRows() }));

        Rejects(() => AccessRule.Where([]));
        Rejects(() => AccessRule.Where(null!));
        Rejects(() => AccessRule.Where([default]));
        Rejects(() => AccessRule.Where(new (string, FilterValue)[1]));
        Rejects(() => AccessRule.Where([("tenant", null!)]));
        Rejects(() => AccessRule.Where([("name", noText)]));
        Rejects(() => AccessRule.Where([("tenant", noNumber!)]));
        Rejects(() => AccessRule.Where([(null!, 42)]));
        Rejects(() => AccessRule.Where([("tenant", 42), ("name", noText)]));

        Rejects(() => FilterValue.AnyOf(null!));
        Rejects(() => AccessRule.Where([("tenant", FilterValue.AnyOf([1, null!]))]));
        Rejects(() => AccessRule.Where([("tenant", FilterValue.AnyOf(new FilterValue[1]))]));
        Rejects(() => AccessRule.Where([("name", FilterValue.AnyOf(["a", noText]))]));
        Rejects(() => AccessRule.Where([("tenant", FilterValue.AnyOf([FilterValue.AnyOf([1])]))]));

        Rejects(() => AccessRule.Where([("v", double.NaN)]));
        Rejects(() => AccessRule.Where([("v", double.PositiveInfinity)]));
        Rejects(() => AccessRule.Where([("v", float.NegativeInfinity)]));
        Rejects(() => AccessRule.Where([("v", FilterValue.AnyOf([1.5, double.NaN]))]));

        Rejects(() => ForUser(AccessRule.Where([("tenant", "42")])));
        Rejects(() => ForUser(AccessRule.Where([("tenant", true)])));
        Rejects(() => ForUser(AccessRule.Where([("tenant", 1.5)])));
        Rejects(() => ForUser(AccessRule.Where([("tenant", 9007199254740992.0)])));
        Rejects(() => ForUser(AccessRule.Where([("tenant", ulong.MaxValue)])));
        Rejects(() => ForUser(AccessRule.Where([("typo", 42)])));

        Rejects(() => AccessRule.AllRows(null!));
        Rejects(() => AccessRule.AllRows([null!]));
        Rejects(() => AccessRule.Where([("tenant", 42)], null!));
        Rejects(() => ForUser(AccessRule.AllRows(["typo"])));
    }

    [Fact]
    public void InvalidTextInAFilterIsRejectedAndNotReplaced()
    {
        Rejects(() => AccessRule.Where([("name", "a\ud800")]));
        Rejects(() => AccessRule.Where([("na\udc00me", "a")]));
        Rejects(() => AccessRule.AllRows(["na\udc00me"]));
        Assert.Equal<object>(["é😀\\\""], Params(("name", "é😀\\\"")));
    }

    private enum Tenant { First = 1 }

    [Fact]
    public void OnlyExactTypesConvertToAFilterValue()
    {
        // `dynamic` applies the compiler's conversion rules at run time.
        static FilterValue Convert(dynamic value) => value;
        object[] rejected =
        [
            'a', 1m, 1.5m, Tenant.First, DateTime.UtcNow, DateTimeOffset.UtcNow, Guid.Empty, DBNull.Value, new object(),
            (Int128)1, (Half)1, new[] { 1, 2 }, new List<FilterValue> { 1 },
        ];
        foreach (var value in rejected)
        {
            var error = Record.Exception(() => Convert(value));
            // At run time, the obsolete conversion from char is not an error, so it gives the text.
            Assert.True(error is RuntimeBinderException || value is char, $"{value.GetType()} was accepted.");
        }
        Assert.Equal<object>(["a"], Params(("name", Convert('a'))));

        object[] integers = [(sbyte)7, (byte)7, (short)7, (ushort)7, 7, 7u, 7L, 7UL];
        foreach (var value in integers)
        {
            Assert.Equal<object>([7L], Params(("tenant", Convert(value))));
        }
        // If this went through a double, the last digit would change.
        Assert.Equal<object>([9007199254740993L], Params(("tenant", 9007199254740993UL)));
        Assert.Equal<object>([1.5, 3.0], Params(("v", 1.5f), ("v", 3f)));
    }

    [Fact]
    public void ChangingTheOptionsLaterDoesNotChangeTheAccess()
    {
        var tenants = new List<FilterValue> { 42 };
        var conditions = new List<(string, FilterValue)> { ("tenant", FilterValue.AnyOf(tenants)) };
        var hide = new List<string> { "tenant" };
        var tables = new Dictionary<string, AccessRule> { ["Events"] = AccessRule.Where(conditions, hide) };
        var user = KayCue.ForUser(tables);
        tenants.Add(7);
        conditions.Clear();
        hide.Clear();
        tables["Events"] = AccessRule.AllRows();
        tables["Secrets"] = AccessRule.AllRows();
        Assert.Equal<object>([42L], user.Compile("Events", Dialect.Postgres).Params);
        Assert.Single(user.Check("Events | project tenant"));
        Assert.Single(user.Check("Secrets"));
    }

    [Fact]
    public void LazyListsAreReadOnce()
    {
        var reads = 0;
        IEnumerable<T> Lazy<T>(T value)
        {
            reads++;
            yield return value;
        }
        var rule = AccessRule.Where(Lazy(("tenant", FilterValue.AnyOf(Lazy<FilterValue>(42)))), Lazy("tenant"));
        Assert.Equal(3, reads);
        var user = ForUser(rule);
        Assert.Equal<object>([42L], user.Compile("Events", Dialect.Postgres).Params);
        Assert.Single(user.Check("Events | project tenant"));
        Assert.Equal(3, reads);
    }

    [Fact]
    public void RowFiltersAcceptListsAndConvertNumbersToTheColumnType()
    {
        Assert.Equal<object>(
            [1L, 2L, 3.0, true, "a"],
            Params(("tenant", FilterValue.AnyOf([1, 2L])), ("v", 3.0), ("ok", true), ("name", "a")));
        long[] ids = [1, 2];
        Assert.Equal<object>([1L, 2L], Params(("tenant", FilterValue.AnyOf([.. ids]))));
        var none = ForUser(AccessRule.Where([("tenant", FilterValue.AnyOf([]))])).Compile("Events", Dialect.Postgres);
        Assert.Empty(none.Params);
        Assert.Contains("WHERE (1 = 0)", none.Sql);
        // Two conditions on one column must both match.
        Assert.Matches(@"\(c0 = .*\) AND \(c0 = ", ForUser(AccessRule.Where([("tenant", 1), ("tenant", 2)])).Compile("Events", Dialect.Postgres).Sql);
    }

    [Fact]
    public void RejectsAnInvalidSchema()
    {
        static KayCueTranslator Create(TableDefinition table) =>
            new(new Dictionary<string, TableDefinition> { ["T"] = table });
        Rejects(() => new KayCueTranslator(null!));
        Rejects(() => Create(null!));
        Rejects(() => Create(new([])));
        Rejects(() => new TableDefinition(null!));
        Rejects(() => new TableDefinition([default]));
        Rejects(() => Create(new([("a", default)])));
        Rejects(() => Create(new([("a", (ColumnType)99)])));
        Rejects(() => Create(new([("a", ColumnType.TimeSpan)])));
        Rejects(() => Create(new([("a", ColumnType.Long, TimeUnit.Seconds)])));
        Rejects(() => Create(new([("a", ColumnType.DateTime, default(TimeUnit))])));
        Rejects(() => Create(new([("a", ColumnType.DateTime, (TimeUnit)99)])));
        Rejects(() => new TableDefinition([default(ColumnDefinition)]));
        Rejects(() => Create(new([new("a", ColumnType.Bool, Storage: (Storage)99)])));
        Rejects(() => Create(new([new("a", ColumnType.Long, Storage: Storage.Text)])));
        Rejects(() => Create(new([("a", ColumnType.Long)], key: "b")));
        Rejects(() => Create(new([("a", ColumnType.Long)], key: "")));
        Rejects(() => Create(new([("a", ColumnType.Long)], key: "\udc00")));
        Rejects(() => Create(new([new("a", ColumnType.Long, Source: "")])));
        static TableDefinition WithPath(ColumnType type, string path, ColumnType pathType) =>
            new([new("a", type, Paths: new Dictionary<string, ColumnType> { [path] = pathType })]);
        Rejects(() => Create(WithPath(ColumnType.Long, "b", ColumnType.Long)));
        Rejects(() => Create(WithPath(ColumnType.Dynamic, "b c", ColumnType.Long)));
        Rejects(() => Create(WithPath(ColumnType.Dynamic, "b", default)));
        Rejects(() => Create(WithPath(ColumnType.Dynamic, "['\udc00']", ColumnType.Long)));
        Rejects(() => Create(new([new("a", ColumnType.Long, Source: "\udc00")])));
        Rejects(() => Create(new([new("a", ColumnType.Long, Source: "b"), ("b", ColumnType.Long)])));
        Rejects(() => new TableDefinition((IEnumerable<ColumnDefinition>)null!));
        Rejects(() => Create(new([("a", ColumnType.Long), ("a", ColumnType.Long)])));
        Rejects(() => Create(new([("a", ColumnType.Long)], source: [])));
        Rejects(() => new TableDefinition([("a", ColumnType.Long)], source: [null!]));
    }

    [Fact]
    public void SuggestsTheKnownPathsOfADynamicColumn()
    {
        var paths = new Dictionary<string, ColumnType>
        {
            ["command"] = ColumnType.String, ["exit.code"] = ColumnType.Long, ["['file-path']"] = ColumnType.String,
        };
        var table = new TableDefinition([("id", ColumnType.Long), new("input", ColumnType.Dynamic, Paths: paths)]);
        paths.Clear();
        var user = new KayCueTranslator(new Dictionary<string, TableDefinition> { ["Docs"] = table })
            .ForUser(new Dictionary<string, AccessRule> { ["Docs"] = AccessRule.AllRows() });
        Assert.Equal(
            [("command", "string"), ("exit", "dynamic"), ("['file-path']", "string")],
            user.Complete("Docs | where input.", 19).Items.Select(i => (i.InsertText, i.Detail)));
        Assert.Equal("code: long", user.Hover("Docs | where input.exit.code", 25)!.Title);
    }

    [Fact]
    public void ColumnsCanHaveAnotherNameInTheDatabase()
    {
        var calls = new KayCueTranslator(new Dictionary<string, TableDefinition>
        {
            ["Calls"] = new([
                ("id", ColumnType.Long), new("level", ColumnType.String, Source: "severity"),
                new("ts", ColumnType.DateTime, TimeUnit.Seconds, "created"),
            ]),
        });
        var query = calls.ForUser(new Dictionary<string, AccessRule> { ["Calls"] = AccessRule.Where([("level", "error")]) })
            .Compile("Calls | where ts > datetime(2024-01-01)", Dialect.Postgres);
        Assert.Equal(["id", "level", "ts"], query.Columns.Select(c => c.Name));
        Assert.Matches("t\\.\"severity\".*t\\.\"created\"", query.Sql);
        Rejects(() => calls.ForUser(new Dictionary<string, AccessRule> { ["Calls"] = AccessRule.Where([("severity", "error")]) }));
    }

    [Fact]
    public void ReadsBooleansThatAreStoredAsTextAndCarriesTheKey()
    {
        var runs = new KayCueTranslator(new Dictionary<string, TableDefinition>
        {
            ["Runs"] = new([("id", ColumnType.Long), new("failed", ColumnType.Bool, Storage: Storage.Text)], key: "id"),
        });
        var user = runs.ForUser(new Dictionary<string, AccessRule> { ["Runs"] = AccessRule.Where([("failed", true)]) });
        var query = user.Compile("Runs | project failed", Dialect.Sqlite);
        Assert.Equal<object>(["true"], query.Params);
        Assert.Equal([new ResultColumn("failed", ColumnType.Bool)], query.Columns);
        Assert.Equal(new ResultColumn("kaycue_key", ColumnType.Long), query.Key);
        Assert.Null(user.Compile("Runs | count", Dialect.Sqlite).Key);
        Rejects(() => runs.ForUser(new Dictionary<string, AccessRule> { ["Runs"] = AccessRule.AllRows(["id"]) }));
    }

    [Fact]
    public void ReadsDatetimesAndTimespansThatAreStoredAsIntegers()
    {
        var calls = new KayCueTranslator(new Dictionary<string, TableDefinition>
        {
            ["Calls"] = new([
                ("id", ColumnType.Long), ("ts", ColumnType.DateTime, TimeUnit.Milliseconds),
                ("d", ColumnType.TimeSpan, TimeUnit.Seconds),
            ]),
        });
        var query = calls.ForUser(new Dictionary<string, AccessRule> { ["Calls"] = AccessRule.AllRows() })
            .Compile("Calls | where ts > datetime(2024-01-01) and d > 1m", Dialect.Sqlite);
        Assert.Equal<object>([1704067200000L, 60L], query.Params);
        Assert.Equal([ColumnType.Long, ColumnType.DateTime, ColumnType.TimeSpan], query.Columns.Select(c => c.Type));
    }

    [Fact]
    public void RejectsInvalidArguments()
    {
        Assert.Throws<ArgumentNullException>(() => User.Compile(null!, Dialect.Postgres));
        Assert.Throws<ArgumentNullException>(() => User.Check(null!));
        Rejects(() => User.Compile("Events", default));
        Rejects(() => User.Compile("Events", (Dialect)99));
        Rejects(() => KayCue.SessionSetup(default));
    }

    [Fact]
    public void InvalidTextInAQueryKeepsAllOffsets()
    {
        Assert.Empty(User.Check("Events | where name == '\ud800'"));
        const string query = "Events | where name == '\udc00\ud800\ud800😀\ud800' and nope == 1";
        var span = Assert.Single(User.Check(query)).Span;
        Assert.Equal("nope", query[span.Start..span.End]);
        Assert.Equal<object>([42L, "\ufffda"], User.Compile("Events | where name == '\ud800a'", Dialect.Postgres).Params);
    }

    [Fact]
    public void SurvivesUnusualTextAndKeepsSchemasSeparate()
    {
        Assert.NotEmpty(User.Check(new string('(', 60_000)));
        Assert.Equal("limit_exceeded", User.Check("Events | where " + new string('(', 60_000))[0].Code);
        Assert.Equal("limit_exceeded", User.Check(new string('x', 1_000_000))[0].Code);
        var other = new KayCueTranslator(new Dictionary<string, TableDefinition> { ["Other"] = new([("a", ColumnType.Long)]) });
        Assert.Empty(other.ForUser(new Dictionary<string, AccessRule> { ["Other"] = AccessRule.AllRows() }).Check("Other"));
        Assert.Empty(User.Check("Events"));
    }

    [Fact]
    public void ProvidesTheSessionSetupStatements()
    {
        Assert.Equal("SET TIME ZONE 'UTC'", KayCue.SessionSetup(Dialect.Postgres));
        Assert.Equal("SET time_zone = '+00:00'", KayCue.SessionSetup(Dialect.MySql));
    }

    [Fact]
    public async Task ThreadsNeverShareAnInstance()
    {
        // The threads share two objects, and each user must always get only their own filter.
        var users = Enumerable.Range(0, 20).Select(i => ForUser(AccessRule.Where([("tenant", i)], hide: ["tenant"]))).ToArray();
        await Parallel.ForAsync(0, 2_000, new ParallelOptions { MaxDegreeOfParallelism = 8 }, (i, _) =>
        {
            var tenant = i % users.Length;
            var query = users[tenant].Compile($"Events | where id == {i}", Dialect.Postgres);
            Assert.Equal<object>([(long)tenant, (long)i], query.Params);
            Assert.Equal("nope" + i, Assert.Single(users[tenant].Check("nope" + i)).Message.Split('\'')[1]);
            return ValueTask.CompletedTask;
        });
    }

    [Fact]
    public void ACrashDiscardsTheInstanceAndTheNextCallWorks()
    {
        var kaycue = new KayCueTranslator(new Dictionary<string, TableDefinition> { ["T"] = new([("a", ColumnType.Long)]) });
        var user = kaycue.ForUser(new Dictionary<string, AccessRule> { ["T"] = AccessRule.Where([("a", 1)]) });
        Assert.True(kaycue.Idle.TryPeek(out var instance));
        // Asking for more memory than exists makes the core crash, and leaves it unusable.
        Assert.ThrowsAny<Exception>(() => instance.Reserve(-1));

        Assert.IsAssignableFrom<Wasmtime.WasmtimeException>(Record.Exception(() => user.Check("T")));
        Assert.Empty(kaycue.Idle);
        Assert.Equal<object>([1L], user.Compile("T", Dialect.Postgres).Params);
        Assert.NotSame(instance, Assert.Single(kaycue.Idle));
    }

    [Fact]
    public void DoesNotKeepTheMemoryOfAVeryLongQuery()
    {
        var kaycue = new KayCueTranslator(new Dictionary<string, TableDefinition> { ["T"] = new([("a", ColumnType.Long)]) });
        var user = kaycue.ForUser(new Dictionary<string, AccessRule> { ["T"] = AccessRule.AllRows() });
        Assert.Equal("limit_exceeded", user.Check(new string('x', 40_000_000))[0].Code);
        Assert.Empty(kaycue.Idle);
        Assert.Empty(user.Check("T"));
        Assert.Single(kaycue.Idle);
    }

    [Fact]
    public void WorksOnAThreadWithASmallStack()
    {
        IReadOnlyList<Diagnostic>? found = null;
        var nested = "Events | where " + new string('(', 60_000);
        var thread = new Thread(() => found = User.Check(nested), maxStackSize: 256 * 1024);
        thread.Start();
        thread.Join();
        Assert.Equal("limit_exceeded", found![0].Code);
    }
}
