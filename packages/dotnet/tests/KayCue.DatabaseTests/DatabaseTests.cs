using System.Data.Common;
using System.Globalization;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using MySqlConnector;
using Npgsql;

namespace KayCue.DatabaseTests;

/// <summary>
/// Checks that the real drivers accept KayCue's parameters. The SQL itself is tested in
/// crates/kaycue-db-tests, which uses the same environment variables.
/// </summary>
public class DatabaseTests
{
    private static readonly KayCueTranslator KayCue = new(new Dictionary<string, TableDefinition>
    {
        ["T"] = new(
            [
                ("id", ColumnType.Long), ("name", ColumnType.String), ("ts", ColumnType.DateTime),
                ("v", ColumnType.Real), ("ok", ColumnType.Bool),
            ],
            source: ["kaycue_dotnet_test"]),
        ["J"] = new([("id", ColumnType.Long), ("j", ColumnType.Dynamic)], source: ["kaycue_dotnet_test"]),
    });

    private static readonly UserQueries User = KayCue.ForUser(
        new Dictionary<string, AccessRule>
        {
            ["T"] = AccessRule.Where([("id", FilterValue.AnyOf([1, 2, 9007199254740993]))]),
            ["J"] = AccessRule.AllRows(),
        },
        maxRows: 100);

    [Fact]
    public async Task Sqlite()
    {
        await using var connection = new SqliteConnection("Data Source=:memory:");
        await connection.OpenAsync(TestContext.Current.CancellationToken);
        await CheckAsync(connection, Dialect.Sqlite, "text", q => Database.QuerySqliteAsync(connection, q));
    }

    [Fact]
    public async Task Postgres()
    {
        var url = Address("KAYCUE_POSTGRES_URL");
        var login = url.UserInfo.Split(':', 2).Select(Uri.UnescapeDataString).ToArray();
        var settings = new NpgsqlConnectionStringBuilder
        {
            Host = url.Host,
            Port = url.IsDefaultPort || url.Port < 0 ? 5432 : url.Port,
            Username = login[0],
            Password = login.ElementAtOrDefault(1),
            Database = url.AbsolutePath.TrimStart('/'),
        };
        await using var source = NpgsqlDataSource.Create(settings);
        await using var connection = await source.OpenConnectionAsync(TestContext.Current.CancellationToken);
        await CheckAsync(connection, Dialect.Postgres, "timestamptz", q => Database.QueryPostgresAsync(connection, q));
    }

    [Fact]
    public async Task MySql()
    {
        var url = Address("KAYCUE_MYSQL_URL");
        var login = url.UserInfo.Split(':', 2).Select(Uri.UnescapeDataString).ToArray();
        var settings = new MySqlConnectionStringBuilder
        {
            Server = url.Host,
            Port = url.Port < 0 ? 3306 : (uint)url.Port,
            UserID = login[0],
            Password = login.ElementAtOrDefault(1),
            Database = url.AbsolutePath.TrimStart('/'),
            DateTimeKind = MySqlDateTimeKind.Utc,
        };
        await using var source = new MySqlDataSource(settings.ConnectionString);
        await using var connection = await source.OpenConnectionAsync(TestContext.Current.CancellationToken);
        await CheckAsync(connection, Dialect.MySql, "datetime(6)", q => Database.QueryMySqlAsync(connection, q));
    }

    private static Uri Address(string variable) =>
        Environment.GetEnvironmentVariable(variable) is { Length: > 0 } url
            ? new Uri(url)
            : throw new InvalidOperationException($"Set {variable} to run this test.");

    private static async Task CheckAsync(
        DbConnection connection, Dialect dialect, string timestamp, Func<CompiledQuery, Task<List<object?[]>>> run)
    {
        async Task Execute(string sql)
        {
            await using var command = connection.CreateCommand();
            command.CommandText = sql;
            await command.ExecuteNonQueryAsync();
        }
        async Task<object?[]> Single(string kql) => Assert.Single(await run(User.Compile(kql, dialect)));
        async Task Ids(long[] expected, string kql) =>
            Assert.Equal(expected, (await run(User.Compile(kql + " | project id", dialect))).Select(row => Assert.IsType<long>(row[0])));

        await Database.SetUpAsync(connection, KayCue, dialect);
        await Execute("DROP TABLE IF EXISTS kaycue_dotnet_test");
        await Execute($"CREATE TABLE kaycue_dotnet_test (id bigint, name varchar(20), ts {timestamp}, v double precision, ok boolean)");
        try
        {
            await Execute("""
                INSERT INTO kaycue_dotnet_test VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true),
                (2, 'é😀', '2024-01-01 11:00:00', 1e300, false), (9007199254740993, 'A', NULL, NULL, NULL), (3, 'b', NULL, 1, true)
                """);

            await Ids([1, 2, 9007199254740993], "T | sort by id asc");
            await Ids([9007199254740993], "T | where id == 9007199254740993");
            await Ids([1], "T | where v == 0.1 and ok == true");
            await Ids([2], "T | where v == 1e300 and ok == false");
            await Ids([2], "T | where name == 'é😀'");
            await Ids([], """T | where name == "a' OR 1=1 -- \\" """);
            await Ids([1], "T | where name =~ 'a' | sort by id asc | take 1");
            await Ids([2], "T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)");

            Assert.Equal([0.5], await Single("T | where id == 1 | project x = id / 2.0"));

            var row = await Single("T | where id == 1 | project name, v, ok, day = bin(ts, 1d), ts");
            Assert.Equal("a", row[0]);
            Assert.Equal(0.1, row[1]);
            // Only Postgres has a Boolean type. The others return an integer.
            Assert.True(dialect == Dialect.Postgres ? row[2] is true : Convert.ToInt64(row[2]) == 1);
            Assert.Equal("2024-01-01T00:00:00.0000000Z", ToUtc(row[3]));
            Assert.Equal("2024-01-01T10:00:00.0000000Z", ToUtc(row[4]));
            Assert.Equal([null, null, null], await Single("T | where id > 2 | project ts, v, ok"));

            await Execute("ALTER TABLE kaycue_dotnet_test ADD COLUMN j json");
            await Execute("""UPDATE kaycue_dotnet_test SET j = '{"é k": "😀", "n": [5, 1.5, 7]}' WHERE id = 1""");
            var json = await Single("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j");
            Assert.Equal(["😀", 7L], json[..2]);
            Assert.True(JsonElement.DeepEquals(JsonElement.Parse("""{"é k": "😀", "n": [5, 1.5, 7]}"""), JsonElement.Parse(Assert.IsType<string>(json[2]))));

            // Users choose the names of new columns, so a driver could mistake these names for parameters or comments.
            var odd = User.Compile("T | where id == 1 | project ['a?'] = 'x?', ['@b$1:c#d'] = id + 5, ['--?1/*'] = 'y'", dialect);
            Assert.Equal(["x?", 6L, "y"], Assert.Single(await run(odd)));
        }
        finally
        {
            await Execute("DROP TABLE kaycue_dotnet_test");
        }
    }

    private static string ToUtc(object? value)
    {
        if (value is not DateTime time)
        {
            // SQLite has no datetime type, so it returns text.
            time = DateTime.Parse(Assert.IsType<string>(value), CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind);
        }
        Assert.Equal(DateTimeKind.Utc, time.Kind);
        return time.ToString("O");
    }
}
