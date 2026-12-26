<?php

// Opens a database connection that is set up the way KayCue needs, and runs compiled queries on it.
// Each `run` function below is complete, so that you can copy the one for your driver.

declare(strict_types=1);

namespace KayCue\Examples;

use KayCue\CompiledQuery;
use KayCue\KayCue;

/**
 * Runs a query with PDO for SQLite or MySQL. Do not use this for Postgres.
 *
 * @return list<array<string, mixed>>
 */
function runPdo(\PDO $pdo, CompiledQuery $query): array
{
    $statement = $pdo->prepare($query->sql);
    foreach ($query->params as $index => $value) {
        // `execute($params)` would send every value as a string. PDO has no type for floats, and a
        // normal conversion to a string would round them, so this writes all 17 digits.
        match (true) {
            is_int($value) => $statement->bindValue($index + 1, $value, \PDO::PARAM_INT),
            is_bool($value) => $statement->bindValue($index + 1, $value, \PDO::PARAM_BOOL),
            is_float($value) => $statement->bindValue($index + 1, sprintf('%.16e', $value)),
            default => $statement->bindValue($index + 1, $value),
        };
    }
    $statement->execute();
    return $statement->fetchAll(\PDO::FETCH_ASSOC);
}

/**
 * Postgres reads all of these as text. A normal conversion would round floats, and turn false into ''.
 *
 * @return list<string>
 */
function postgresParams(CompiledQuery $query): array
{
    return array_map(static fn(bool|int|float|string $value): string => match (true) {
        is_bool($value) => $value ? 't' : 'f',
        is_float($value) => sprintf('%.16e', $value),
        default => (string) $value,
    }, $query->params);
}

/**
 * Runs a query with PHP's pgsql extension.
 *
 * @return list<array<string, mixed>>
 */
function runPgsql(\PgSql\Connection $connection, CompiledQuery $query): array
{
    $result = pg_query_params($connection, $query->sql, postgresParams($query));
    if ($result === false) {
        throw new \RuntimeException(pg_last_error($connection));
    }
    return pg_fetch_all($result);
}

/**
 * Runs a query with PDO for Postgres.
 *
 * PDO does not support the `$1` parameters of Postgres, and sends null for each of them without an error.
 * Therefore, this replaces them with `?`, which PDO turns back into `$1`, and so on. The values are bound.
 *
 * @return list<array<string, mixed>>
 */
function runPdoPostgres(\PDO $pdo, CompiledQuery $query): array
{
    if (str_contains($query->sql, '\\"')) {
        // Older versions of PDO read this as an escaped quote, but Postgres does not.
        throw new \RuntimeException('PDO does not support names with a backslash at the end or before a double quote.');
    }
    // KayCue writes each parameter exactly once and in order, which this checks. Names in quotes can
    // contain anything, so they must stay the same.
    $count = 0;
    $sql = preg_replace_callback('/"[^"]*"|\'[^\']*\'|\$[0-9]*|\?/', static function (array $match) use (&$count): string {
        if ($match[0][0] === '"' || $match[0][0] === "'") {
            return $match[0];
        }
        if ($match[0] !== '$' . ++$count) {
            throw new \RuntimeException("The SQL has an unexpected '{$match[0]}'.");
        }
        return '?';
    }, $query->sql);
    if ($sql === null || $count !== count($query->params)) {
        throw new \RuntimeException('The SQL and the values do not match.');
    }
    $statement = $pdo->prepare($sql, [\PDO::ATTR_EMULATE_PREPARES => false]);
    $statement->execute(postgresParams($query));
    return $statement->fetchAll(\PDO::FETCH_ASSOC);
}

/**
 * Runs a query with the mysqli extension.
 *
 * @return list<array<string, mixed>>
 */
function runMysqli(\mysqli $connection, CompiledQuery $query): array
{
    $statement = $connection->prepare($query->sql);
    if ($query->params !== []) {
        $types = array_map(static fn(bool|int|float|string $value): string => match (true) {
            is_float($value) => 'd',
            is_string($value) => 's',
            default => 'i',
        }, $query->params);
        $statement->bind_param(implode('', $types), ...$query->params);
    }
    $statement->execute();
    return $statement->get_result()->fetch_all(MYSQLI_ASSOC);
}

/**
 * Runs a query with the sqlite3 extension.
 *
 * @return list<array<string, mixed>>
 */
function runSqlite3(\SQLite3 $database, CompiledQuery $query): array
{
    $statement = $database->prepare($query->sql);
    foreach ($query->params as $index => $value) {
        $statement->bindValue($index + 1, $value, match (true) {
            is_float($value) => SQLITE3_FLOAT,
            is_string($value) => SQLITE3_TEXT,
            default => SQLITE3_INTEGER,
        });
    }
    $result = $statement->execute();
    $rows = [];
    while (($row = $result->fetchArray(SQLITE3_ASSOC)) !== false) {
        $rows[] = $row;
    }
    return $rows;
}

/** A database for the examples and the tests. */
final readonly class Database
{
    /**
     * @param \Closure(string): mixed $statement runs SQL without parameters
     * @param \Closure(CompiledQuery): list<array<string, mixed>> $run
     */
    public function __construct(public string $dialect, public \Closure $statement, public \Closure $run) {}
}

/** @param string $driver `pdo`, or the name of the PHP extension: `sqlite3`, `pgsql`, or `mysqli` */
function openDatabase(string $url, KayCue $kaycue, string $driver = 'pdo'): Database
{
    if (str_starts_with($url, 'sqlite:')) {
        if ($driver === 'sqlite3') {
            $database = new \SQLite3(substr($url, strlen('sqlite:')));
            $database->enableExceptions(true);
            return new Database('sqlite', $database->exec(...), static fn(CompiledQuery $q): array => runSqlite3($database, $q));
        }
        $pdo = new \PDO($url);
        return new Database('sqlite', $pdo->exec(...), static fn(CompiledQuery $q): array => runPdo($pdo, $q));
    }

    $parts = parse_url($url) ?: [];
    $host = $parts['host'] ?? '127.0.0.1';
    $user = rawurldecode($parts['user'] ?? '');
    $password = rawurldecode($parts['pass'] ?? '');
    $name = ltrim($parts['path'] ?? '', '/');

    // KayCue sends UTF-8 text. The session setup makes all datetimes use UTC. The timeout stops slow
    // queries, because a valid query can still be expensive.
    if (str_starts_with($url, 'postgres')) {
        $port = $parts['port'] ?? 5432;
        $setup = $kaycue->sessionSetup('postgres') . "; SET client_encoding = 'UTF8'; SET statement_timeout = 5000";
        if ($driver === 'pgsql') {
            $quote = static fn(string $value): string => "'" . addcslashes($value, "'\\") . "'";
            $connection = pg_connect("host={$quote($host)} port={$port} dbname={$quote($name)} user={$quote($user)} password={$quote($password)}", PGSQL_CONNECT_FORCE_NEW);
            pg_query($connection, $setup);
            return new Database('postgres', static fn(string $sql): mixed => pg_query($connection, $sql), static fn(CompiledQuery $q): array => runPgsql($connection, $q));
        }
        $pdo = new \PDO("pgsql:host={$host};port={$port};dbname={$name}", $user, $password);
        $pdo->exec($setup);
        return new Database('postgres', $pdo->exec(...), static fn(CompiledQuery $q): array => runPdoPostgres($pdo, $q));
    }

    $port = $parts['port'] ?? 3306;
    if ($driver === 'mysqli') {
        $connection = new \mysqli($host, $user, $password, $name, $port);
        $connection->set_charset('utf8mb4');
        $connection->query($kaycue->sessionSetup('mysql'));
        $connection->query('SET max_execution_time = 5000');
        return new Database('mysql', $connection->query(...), static fn(CompiledQuery $q): array => runMysqli($connection, $q));
    }
    $pdo = new \PDO("mysql:host={$host};port={$port};dbname={$name};charset=utf8mb4", $user, $password, [
        // By default, PDO inserts the values into the SQL text, and searches the text for `?` in a way that
        // does not understand all names. This binds the values instead.
        \PDO::ATTR_EMULATE_PREPARES => false,
    ]);
    $pdo->exec($kaycue->sessionSetup('mysql'));
    $pdo->exec('SET max_execution_time = 5000');
    return new Database('mysql', $pdo->exec(...), static fn(CompiledQuery $q): array => runPdo($pdo, $q));
}
