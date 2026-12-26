<?php

declare(strict_types=1);

namespace KayCue\Tests;

use KayCue\Examples\Database;
use KayCue\KayCue;
use KayCue\UserQueries;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

use function KayCue\Examples\openDatabase;

require_once __DIR__ . '/../examples/database.php';

/**
 * Checks that the real drivers accept KayCue's parameters, with the functions that the README recommends.
 * The SQL itself is tested in crates/kaycue-db-tests, which uses the same environment variables.
 */
final class DatabaseTest extends TestCase
{
    private Database $database;
    private UserQueries $user;

    /** @return iterable<string, array{string, string|null}> */
    public static function drivers(): iterable
    {
        yield 'SQLite with PDO' => ['pdo', null];
        yield 'SQLite with sqlite3' => ['sqlite3', null];
        yield 'Postgres with PDO' => ['pdo', 'KAYCUE_POSTGRES_URL'];
        yield 'Postgres with pgsql' => ['pgsql', 'KAYCUE_POSTGRES_URL'];
        yield 'MySQL with PDO' => ['pdo', 'KAYCUE_MYSQL_URL'];
        yield 'MySQL with mysqli' => ['mysqli', 'KAYCUE_MYSQL_URL'];
    }

    #[DataProvider('drivers')]
    public function testDriver(string $driver, ?string $variable): void
    {
        $url = $variable === null ? 'sqlite::memory:' : getenv($variable);
        self::assertNotFalse($url, "Set {$variable} to run this test.");
        $kaycue = new KayCue(['T' => [
            'source' => 'kaycue_php_test',
            'columns' => ['id' => 'long', 'name' => 'string', 'ts' => 'datetime', 'v' => 'real', 'ok' => 'bool'],
        ], 'J' => ['source' => 'kaycue_php_test', 'columns' => ['id' => 'long', 'j' => 'dynamic']]]);
        $tables = ['T' => ['where' => ['id' => [1, 2, 9007199254740993]]], 'J' => ['allRows' => true]];
        $this->user = $kaycue->forUser($tables, maxRows: 100);
        $this->database = openDatabase($url, $kaycue, $driver);
        $timestamp = ['postgres' => 'timestamptz', 'mysql' => 'datetime(6)', 'sqlite' => 'text'][$this->database->dialect];
        $execute = $this->database->statement;
        $execute('DROP TABLE IF EXISTS kaycue_php_test');
        $execute("CREATE TABLE kaycue_php_test (id bigint, name varchar(20), ts {$timestamp}, v double precision, ok boolean)");
        try {
            $execute("INSERT INTO kaycue_php_test VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true),
                (2, 'é😀', '2024-01-01 11:00:00', 1e300, false), (9007199254740993, 'A', NULL, 0.30000000000000004, NULL),
                (3, 'b', NULL, 1, true)");

            self::assertSame([1, 2, 9007199254740993], $this->ids('T | sort by id asc'));
            self::assertSame([9007199254740993], $this->ids('T | where id == 9007199254740993'));
            self::assertSame([1], $this->ids('T | where v == 0.1 and ok == true'));
            self::assertSame([2], $this->ids('T | where v == 1e300 and ok == false'));
            // This value needs all 17 digits.
            self::assertSame([9007199254740993], $this->ids('T | where v == 0.30000000000000004'));
            self::assertSame([], $this->ids('T | where v == 0.3'));
            self::assertSame([2], $this->ids("T | where name == 'é😀'"));
            self::assertSame([1], $this->ids("T | where name =~ 'a' | sort by id asc | take 1"));
            self::assertSame([2], $this->ids('T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)'));
            // More than nine parameters, one value twice, and an order that differs from the text of the query.
            self::assertSame([1, 2], $this->ids("T | where id == 1 or id == 1 or id == 2 or id == 4 or id == 5 or id == 6 or id == 7 or name == 'x' | sort by id asc | take 5"));

            // Quotes, backslashes, and characters that some drivers use for parameters, as a value and as a name.
            foreach (["?", '??', ':a', '$1', "'", '"', '`', '\\', "\\'", '\\"?', "'?", '`?', '-- ?', '/* ? */', "' OR 1=1 --"] as $text) {
                $literal = "'" . addcslashes($text, "\\'") . "'";
                $query = "T | where id == 1 | project x = strcat({$literal}, name), ['a" . addcslashes($text, "\\'") . "'] = id";
                if ($driver === 'pdo' && $this->database->dialect === 'postgres' && in_array($text, ['\\', '\\"?'], true)) {
                    // PDO would misread these names, so there must be an error and not a wrong result.
                    try {
                        $this->rows($query);
                        self::fail($text);
                    } catch (\RuntimeException $error) {
                        self::assertStringContainsString('backslash', $error->getMessage());
                    }
                    $query = "T | where id == 1 | project x = strcat({$literal}, name)";
                    self::assertSame([['x' => "{$text}a"]], $this->rows($query));
                    continue;
                }
                $rows = $this->rows($query);
                self::assertSame([['x' => "{$text}a", "a{$text}" => '1']], array_map(static fn(array $r): array => array_map(strval(...), $r), $rows), $text);
            }

            $execute('ALTER TABLE kaycue_php_test ADD COLUMN j json');
            $execute("UPDATE kaycue_php_test SET j = '" . '{"é k": "😀", "n": [5, 1.5, 7]}' . "' WHERE id = 1");
            $json = $this->rows("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j");
            self::assertCount(1, $json);
            self::assertSame(['😀', '7'], [self::text($json[0]['s']), self::text($json[0]['n'])]);
            self::assertSame('😀', json_decode(self::text($json[0]['j']), true, flags: JSON_THROW_ON_ERROR)['é k'] ?? null);

            $row = $this->rows('T | where id == 1 | extend day = bin(ts, 1d)')[0];
            self::assertStringStartsWith('2024-01-01 10:00:00', str_replace('T', ' ', self::text($row['ts'])));
            self::assertStringStartsWith('2024-01-01 00:00:00', str_replace('T', ' ', self::text($row['day'])));

            // The limit is a parameter too.
            $limited = $kaycue->forUser($tables, maxRows: 2);
            self::assertCount(2, ($this->database->run)($limited->compile('T', $this->database->dialect)));
            self::assertCount(0, ($this->database->run)($kaycue->forUser(['T' => ['where' => ['id' => []]]])->compile('T', $this->database->dialect)));
            self::assertCount(4, ($this->database->run)($kaycue->forUser(['T' => ['allRows' => true]])->compile('T', $this->database->dialect)));
        } finally {
            $execute('DROP TABLE kaycue_php_test');
        }
    }

    /** @return list<array<string, mixed>> */
    private function rows(string $query): array
    {
        return ($this->database->run)($this->user->compile($query, $this->database->dialect));
    }

    /** @return list<int> */
    private function ids(string $query): array
    {
        return array_map(static fn(array $row): int => (int) self::text($row['id']), $this->rows("{$query} | project id"));
    }

    private static function text(mixed $value): string
    {
        assert(is_scalar($value));
        return (string) $value;
    }
}
