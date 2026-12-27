<?php

declare(strict_types=1);

namespace KayCue;

use KayCue\Internal\Core;
use KayCue\Internal\Wire;

/**
 * Holds the schema. Create one when the application starts, and reuse it.
 *
 * @phpstan-type TableDefinition array{source?: string|list<string>, columns: array<array-key, string|array{type: string, unit?: string, storage?: string, source?: string, paths?: array<array-key, string>}>, key?: string}
 * @phpstan-type FilterValue bool|int|float|string
 * @phpstan-type AccessRule array{where: non-empty-array<array-key, FilterValue|list<FilterValue>>, hide?: list<string>}|array{allRows: true, hide?: list<string>}
 */
final readonly class KayCue
{
    private Core $core;

    /**
     * @param array<array-key, TableDefinition> $tables The tables by their KQL names. `source` is the name in
     *     the database, such as `['public', 'events']`, and the default is the KQL name. `columns` contains the type
     *     of each column: `bool`, `long`, `real`, `string`, `datetime`, or `dynamic` (JSON). The names must match the database exactly.
     *     A `datetime` or `timespan` that the database stores as an integer needs an array with its unit, such as
     *     `['type' => 'datetime', 'unit' => 'milliseconds']`. The units are `seconds`, `milliseconds`, and
     *     `microseconds`. For a `datetime`, the number counts from 1970-01-01 UTC.
     *     The array can also have a `source`, which is the column's name in the database.
     *     For a `dynamic` column, it can have `paths`, which lists paths that the values usually have and their
     *     types, such as `['exit.code' => 'long', 'items[0].id' => 'long']`. An index stands for every element.
     *     This only helps `complete` and `hover`, and changes no query.
     *     A `bool` that the database stores as the text `true` or `false` needs
     *     `['type' => 'bool', 'storage' => 'text']`.
     *     `key` is the column that identifies a row, such as `id`. Results then have its value for every row,
     *     even if the query drops the column. An access rule cannot hide it.
     * @param string|null $library The path of the Wasmtime library, if `kaycue-install` did not install it.
     *     Its major version must be 48.
     * @param string|null $cacheDir A directory for compiled machine code, which makes the start much faster. Anyone
     *     who can write to it can run code in your application, so only the PHP user may have write access.
     *
     * @throws ConfigException
     */
    public function __construct(array $tables, ?string $library = null, ?string $cacheDir = null)
    {
        $this->core = new Core(Wire::tables($tables), $library, $cacheDir);
    }

    /**
     * Applies one user's access rules. This is cheap enough to call for each request.
     *
     * Each rule needs either `where` or `'allRows' => true`. Every condition in `where` must match. A list matches
     * any of its values, and an empty list matches no rows. The user cannot see the columns in `hide`, but `where`
     * can still use them.
     *
     * @param array<array-key, AccessRule> $tables The tables that the user can query. Every other table looks as
     *     if it does not exist.
     * @param int|null $maxRows the most rows that any query can return, or null for no limit
     *
     * @throws ConfigException
     */
    public function forUser(array $tables, ?int $maxRows = null): UserQueries
    {
        if ($maxRows !== null && ($maxRows < 0 || $maxRows > 0xFFFFFFFF)) {
            throw new ConfigException("'maxRows' must be from 0 to 4294967295.");
        }
        $access = Wire::access($tables);
        $this->core->call(['method' => 'checkAccess'], $access);
        return new UserQueries($this->core, $access, $maxRows);
    }

    /**
     * Returns the statement that must run once on each new database connection. For SQLite, it does nothing.
     *
     * @param string $dialect `postgres`, `mysql`, or `sqlite`
     *
     * @throws ConfigException
     */
    public function sessionSetup(string $dialect): string
    {
        /** @var array{sql: string} $response */
        $response = $this->core->call(['method' => 'sessionSetup', 'dialect' => $dialect]);
        return $response['sql'];
    }
}
