<?php

declare(strict_types=1);

namespace KayCue\Tests;

use KayCue\ConfigException;
use KayCue\KayCue;
use KayCue\KqlException;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/**
 * Runs the cases that every language wrapper shares through this package's public API.
 * Each case is a message to the core and its response, as described in PROTOCOL.md.
 */
final class CasesTest extends TestCase
{
    /** @return iterable<string, array{array<string, mixed>, array<string, mixed>, list<array<string, mixed>>}> */
    public static function cases(): iterable
    {
        $json = (string) file_get_contents(__DIR__ . '/../../../crates/kaycue-wasm/cases.json');
        /** @var array{tables: list<array<string, mixed>>, cases: list<array{name: string, request: array<string, mixed>, response: array<string, mixed>}>} $file */
        $file = json_decode($json, true, flags: JSON_THROW_ON_ERROR);
        foreach ($file['cases'] as $case) {
            yield $case['name'] => [$case['request'], $case['response'], $file['tables']];
        }
    }

    /**
     * @param array<string, mixed> $request
     * @param array<string, mixed> $response
     * @param list<array<string, mixed>> $tables
     */
    #[DataProvider('cases')]
    public function testCase(array $request, array $response, array $tables): void
    {
        if (isset($response['configError'])) {
            $this->expectException(ConfigException::class);
            self::send($request, $tables);
            return;
        }
        if (isset($response['params']) && is_array($response['params'])) {
            // The test for exact types is here, because 1.0 and 1 are different in PHP.
            $response['params'] = array_map(static fn(mixed $p): mixed => match (true) {
                is_array($p) && is_string($p['bigInt']) => (int) $p['bigInt'],
                is_int($p) => (float) $p,
                default => $p,
            }, $response['params']);
        }
        self::assertSame(self::sorted($response), self::sorted(self::send($request, $tables)));
    }

    /**
     * @param array<string, mixed> $request
     * @param list<array<string, mixed>> $tables
     */
    private static function send(array $request, array $tables): mixed
    {
        // The file has valid requests of known shapes. A wrong shape fails the test anyway.
        /** @var array{method: string, tables: list<array<string, mixed>>, access: list<array<string, mixed>>, maxRows: int|null, query: string, dialect: string, offset: int} $request */
        $method = $request['method'];
        if ($method === 'setSchema') {
            new KayCue(self::schema($request['tables']));
            return [];
        }
        $kaycue = new KayCue(self::schema($tables));
        if ($method === 'sessionSetup') {
            return ['sql' => $kaycue->sessionSetup($request['dialect'])];
        }
        $user = $kaycue->forUser(self::access($request['access']), $request['maxRows'] ?? null);
        try {
            return match ($method) {
                'checkAccess' => [],
                'compile' => $user->compile($request['query'], $request['dialect']),
                'check' => ['diagnostics' => $user->check($request['query'])],
                'complete' => self::inUtf16($request['query'], $user->complete($request['query'], self::byte($request))),
                'hover' => ['hover' => self::inUtf16($request['query'], $user->hover($request['query'], self::byte($request)))],
                default => throw new \LogicException("This test does not support the method '{$method}'."),
            };
        } catch (KqlException $error) {
            return self::inUtf16($request['query'], ['diagnostics' => $error->diagnostics]);
        }
    }

    /** @param array{query: string, offset: int} $request */
    private static function byte(array $request): int
    {
        $prefix = substr(mb_convert_encoding($request['query'], 'UTF-16LE', 'UTF-8'), 0, 2 * $request['offset']);
        return strlen(mb_convert_encoding($prefix, 'UTF-8', 'UTF-16LE'));
    }

    /** Converts all spans in a result to UTF-16, without the package's own conversion. */
    private static function inUtf16(string $query, mixed $value): mixed
    {
        $value = is_object($value) ? get_object_vars($value) : $value;
        if (is_array($value) && isset($value['start'], $value['end'])) {
            return array_map(static fn(mixed $byte): int => is_int($byte)
                ? intdiv(strlen(mb_convert_encoding(substr($query, 0, $byte), 'UTF-16LE', 'UTF-8')), 2) : -1, $value);
        }
        return is_array($value) ? array_map(static fn(mixed $v): mixed => self::inUtf16($query, $v), $value) : $value;
    }

    /** Converts objects to arrays, and sorts the keys. */
    private static function sorted(mixed $value): mixed
    {
        $value = is_object($value) ? get_object_vars($value) : $value;
        if (is_array($value)) {
            array_is_list($value) || ksort($value);
            return array_map(self::sorted(...), $value);
        }
        return $value;
    }

    /**
     * @param list<array<string, mixed>> $tables
     * @return array<array-key, mixed>
     */
    private static function schema(array $tables): array
    {
        /** @var list<array{name: string, source: list<string>, columns: list<array{0: string, 1: string, 2?: array<string, mixed>}>, key?: string}> $tables */
        $column = static fn(array $c): mixed => isset($c[2]) ? ['type' => $c[1], ...$c[2], ...(isset($c[2]['paths']) && is_array($c[2]['paths']) ? ['paths' => array_column($c[2]['paths'], 1, 0)] : [])] : $c[1];
        return array_column(array_map(static fn(array $t): array
            => ['name' => $t['name'], 'table' => ['source' => $t['source'], ...(isset($t['key']) ? ['key' => $t['key']] : []), 'columns' => array_combine(array_column($t['columns'], 0), array_map($column, $t['columns']))]], $tables), 'table', 'name');
    }

    /**
     * @param list<array<string, mixed>> $access
     * @return array<array-key, mixed>
     */
    private static function access(array $access): array
    {
        /** @var list<array{table: string, rows: 'all'|array{where: list<array{column: string, test: array{equals?: array<string, mixed>, in?: list<array<string, mixed>>}}>}, hide: list<string>}> $access */
        $value = static fn(array $v): mixed => match (key($v)) {
            'bigInt' => self::integer($v['bigInt']),
            'number' => (float) $v['number'],
            default => reset($v),
        };
        $rules = [];
        foreach ($access as ['table' => $table, 'rows' => $rows, 'hide' => $hide]) {
            $rule = ['hide' => $hide];
            if ($rows === 'all') {
                $rule['allRows'] = true;
            } else {
                $rule['where'] = [];
                foreach ($rows['where'] as ['column' => $column, 'test' => $test]) {
                    $rule['where'][$column] = isset($test['in']) ? array_map($value, $test['in']) : $value($test['equals'] ?? []);
                }
            }
            $rules[$table] = $rule;
        }
        return $rules;
    }

    /** PHP turns an integer that does not fit in 64 bits into a float. */
    private static function integer(string $digits): int|float
    {
        return 0 + $digits;
    }
}
