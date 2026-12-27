<?php

declare(strict_types=1);

namespace KayCue\Internal;

use KayCue\ConfigException;

/**
 * Converts the application's options to JSON for the core, as `PROTOCOL.md` describes.
 *
 * PHP does not check array types, so this accepts any value and rejects everything that it does not
 * understand. PHP turns array keys such as '123' into integers, so names are cast back to strings.
 *
 * @internal
 */
final class Wire
{
    /** @param array<mixed> $tables */
    public static function tables(array $tables): string
    {
        $wire = [];
        foreach ($tables as $name => $table) {
            $table = self::options($table, ['source', 'columns', 'key'], "The table '{$name}'");
            $source = array_key_exists('source', $table) ? $table['source'] : (string) $name;
            $source = is_string($source) ? [$source] : self::names($source, "The table '{$name}': 'source'");
            $columns = $table['columns'] ?? null;
            if (!is_array($columns)) {
                throw new ConfigException("The table '{$name}' needs 'columns'.");
            }
            $pairs = [];
            foreach ($columns as $column => $definition) {
                $pairs[] = [(string) $column, ...self::column($definition, "The table '{$name}': the column '{$column}'")];
            }
            $entry = ['name' => (string) $name, 'source' => $source, 'columns' => $pairs];
            if (array_key_exists('key', $table)) {
                if (!is_string($table['key'])) {
                    throw new ConfigException("The table '{$name}': 'key' must be the name of a column.");
                }
                $entry['key'] = $table['key'];
            }
            $wire[] = $entry;
        }
        return self::json($wire);
    }

    /**
     * A column is the name of its type, or an array that can also have a unit, a storage, a source, and known paths.
     *
     * @return array{0: string, 1?: non-empty-array<string|list<array{string, string}>>}
     */
    private static function column(mixed $column, string $what): array
    {
        if (is_string($column)) {
            return [$column];
        }
        $column = self::options($column, ['type', 'unit', 'storage', 'source', 'paths'], $what);
        $type = $column['type'] ?? null;
        if (!is_string($type)) {
            throw new ConfigException("{$what} needs a 'type', which must be a string.");
        }
        unset($column['type']);
        $options = [];
        foreach ($column as $option => $value) {
            if ($option === 'paths') {
                $options[$option] = self::paths($value, $what);
                continue;
            }
            if (!is_string($value)) {
                throw new ConfigException("{$what}: '{$option}' must be a string.");
            }
            $options[$option] = $value;
        }
        return $options === [] ? [$type] : [$type, $options];
    }

    /** @return list<array{string, string}> */
    private static function paths(mixed $paths, string $what): array
    {
        if (!is_array($paths)) {
            throw new ConfigException("{$what}: 'paths' must be an array that names the type of each path.");
        }
        $pairs = [];
        foreach ($paths as $path => $type) {
            if (!is_string($type)) {
                throw new ConfigException("{$what}: the type of the path '{$path}' must be a string.");
            }
            $pairs[] = [(string) $path, $type];
        }
        return $pairs;
    }

    /** @param array<mixed> $tables */
    public static function access(array $tables): string
    {
        $wire = [];
        foreach ($tables as $table => $rule) {
            $wire[] = ['table' => (string) $table, ...self::rule($rule, "The access rule for '{$table}'")];
        }
        return self::json($wire);
    }

    /** @return array{rows: 'all'|array{where: non-empty-list<mixed>}, hide: list<string>} */
    private static function rule(mixed $rule, string $what): array
    {
        $rule = self::options($rule, ['where', 'allRows', 'hide'], $what);
        $hide = array_key_exists('hide', $rule) ? self::names($rule['hide'], "{$what}: 'hide'") : [];
        $hasWhere = array_key_exists('where', $rule);
        $hasAllRows = array_key_exists('allRows', $rule);
        if ($hasAllRows && $rule['allRows'] === true && !$hasWhere) {
            return ['rows' => 'all', 'hide' => $hide];
        }
        $where = $rule['where'] ?? null;
        if ($hasAllRows || !is_array($where) || $where === []) {
            throw new ConfigException("{$what} needs either 'where' with at least one column, or 'allRows' => true.");
        }
        $conditions = [];
        foreach ($where as $column => $value) {
            $test = is_array($value)
                ? ['in' => array_map(static fn(mixed $v): array => self::value($v, "{$what}: '{$column}'"), self::list($value, "{$what}: '{$column}'"))]
                : ['equals' => self::value($value, "{$what}: '{$column}'")];
            $conditions[] = ['column' => (string) $column, 'test' => $test];
        }
        return ['rows' => ['where' => $conditions], 'hide' => $hide];
    }

    /** @return array<string, bool|string|float> */
    private static function value(mixed $value, string $what): array
    {
        return match (true) {
            is_bool($value) => ['bool' => $value],
            is_int($value) => ['bigInt' => (string) $value],
            is_string($value) => ['string' => $value],
            is_float($value) && is_finite($value) => ['number' => self::exact($value, $what)],
            // This includes null, which often means that a user has no tenant.
            default => throw new ConfigException(
                "{$what} must be a bool, int, finite float, or string, but it is " . (is_float($value) ? 'NAN or INF' : get_debug_type($value)) . '.',
            ),
        };
    }

    /** The PHP setting `serialize_precision` can make json_encode round numbers. */
    private static function exact(float $value, string $what): float
    {
        if ((float) json_encode($value) !== $value) {
            throw new ConfigException("{$what} cannot be sent exactly. Set 'serialize_precision' to -1 in php.ini.");
        }
        return $value;
    }

    /**
     * Rejects misspelled options. Ignoring them would be dangerous, because `['wehre' => ...]`
     * would silently remove a row filter.
     *
     * @param list<string> $allowed
     * @return array<mixed>
     */
    private static function options(mixed $value, array $allowed, string $what): array
    {
        if (!is_array($value)) {
            throw new ConfigException("{$what} must be an array.");
        }
        foreach (array_keys($value) as $key) {
            if (!in_array($key, $allowed, true)) {
                throw new ConfigException("{$what} has the unknown option '{$key}'. Use " . implode(', ', $allowed) . '.');
            }
        }
        return $value;
    }

    /**
     * @param array<mixed> $value
     * @return list<mixed>
     */
    private static function list(array $value, string $what): array
    {
        if (!array_is_list($value)) {
            throw new ConfigException("{$what} must be a list. If you filtered an array, use array_values().");
        }
        return $value;
    }

    /** @return list<string> */
    private static function names(mixed $value, string $what): array
    {
        $names = [];
        foreach (is_array($value) ? self::list($value, $what) : [$value] as $name) {
            if (!is_array($value) || !is_string($name)) {
                throw new ConfigException("{$what} must be a list of strings.");
            }
            $names[] = $name;
        }
        return $names;
    }

    private static function json(mixed $value): string
    {
        try {
            return json_encode($value, JSON_THROW_ON_ERROR);
        } catch (\JsonException $error) {
            throw new ConfigException("The options cannot be sent as JSON: {$error->getMessage()}.", previous: $error);
        }
    }
}
