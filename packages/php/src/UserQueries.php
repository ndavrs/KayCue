<?php

declare(strict_types=1);

namespace KayCue;

use KayCue\Internal\Core;

/**
 * Translates and analyzes the queries of one user. {@see KayCue::forUser()} creates it.
 *
 * @phpstan-type WireSpan array{start: int, end: int}
 * @phpstan-type WireDiagnostics list<array{code: string, message: string, span: WireSpan}>
 */
final readonly class UserQueries
{
    /**
     * @internal
     * @param string $access the access rules as JSON, so that nothing can change them later
     */
    public function __construct(private Core $core, private string $access, private ?int $maxRows) {}

    /**
     * Translates a query.
     *
     * Do not pass SQL for Postgres to `PDO::prepare`. PDO does not support its `$1` parameters, and sends
     * null for each value without an error. The README shows what to do instead.
     *
     * @param string $dialect `postgres`, `mysql`, or `sqlite`
     *
     * @throws KqlException if the query has errors
     * @throws ConfigException
     */
    public function compile(string $query, string $dialect): CompiledQuery
    {
        $offsets = new Utf16Offsets($query);
        /** @var array{diagnostics: WireDiagnostics}|array{sql: string, params: list<bool|int|float|string|array{bigInt: string}>, columns: list<array{name: string, type: string}>, key: array{name: string, type: string}|null} $response */
        $response = $this->core->call(
            ['method' => 'compile', 'query' => $offsets->text, 'dialect' => $dialect, 'maxRows' => $this->maxRows],
            $this->access,
        );
        if (isset($response['diagnostics'])) {
            throw new KqlException(self::diagnostics($offsets, $response['diagnostics']));
        }
        $params = array_map(static fn(bool|int|float|string|array $param): bool|int|float|string => match (true) {
            // The core allows only integers that fit in 64 bits.
            is_array($param) => (int) $param['bigInt'],
            // This is a `real` value. JSON does not keep the difference between 1 and 1.0.
            is_int($param) => (float) $param,
            default => $param,
        }, $response['params']);
        $columns = array_map(static fn(array $c): Column => new Column($c['name'], $c['type']), $response['columns']);
        $key = $response['key'];
        return new CompiledQuery($response['sql'], $params, $columns, $key === null ? null : new Column($key['name'], $key['type']));
    }

    /**
     * Returns the errors in a query.
     *
     * @return list<Diagnostic>
     */
    public function check(string $query): array
    {
        $offsets = new Utf16Offsets($query);
        /** @var array{diagnostics: WireDiagnostics} $response */
        $response = $this->core->call(['method' => 'check', 'query' => $offsets->text], $this->access);
        return self::diagnostics($offsets, $response['diagnostics']);
    }

    /** Suggests what can be typed at a byte offset. */
    public function complete(string $query, int $offset): Completions
    {
        $offsets = new Utf16Offsets($query);
        /** @var array{replace: WireSpan, items: list<array{label: string, insertText: string, kind: string, detail: string, documentation: string}>} $response */
        $response = $this->atOffset('complete', $offsets, $offset);
        return new Completions(self::span($offsets, $response['replace']), array_map(
            static fn(array $i): CompletionItem
                => new CompletionItem($i['label'], $i['insertText'], $i['kind'], $i['detail'], $i['documentation']),
            $response['items'],
        ));
    }

    /** Describes the word at a byte offset. */
    public function hover(string $query, int $offset): ?Hover
    {
        $offsets = new Utf16Offsets($query);
        /** @var array{hover: array{span: WireSpan, title: string, documentation: string}|null} $response */
        $response = $this->atOffset('hover', $offsets, $offset);
        $hover = $response['hover'];
        return $hover === null ? null : new Hover(self::span($offsets, $hover['span']), $hover['title'], $hover['documentation']);
    }

    /** @return array<mixed> */
    private function atOffset(string $method, Utf16Offsets $offsets, int $offset): array
    {
        $request = ['method' => $method, 'query' => $offsets->text, 'offset' => min($offsets->toUtf16($offset), 0xFFFFFFFF)];
        return $this->core->call($request, $this->access);
    }

    /**
     * @param WireDiagnostics $diagnostics
     * @return list<Diagnostic>
     */
    private static function diagnostics(Utf16Offsets $offsets, array $diagnostics): array
    {
        return array_map(
            static fn(array $d): Diagnostic => new Diagnostic($d['code'], $d['message'], self::span($offsets, $d['span'])),
            $diagnostics,
        );
    }

    /** @param WireSpan $span */
    private static function span(Utf16Offsets $offsets, array $span): Span
    {
        return new Span($offsets->toByte($span['start']), $offsets->toByte($span['end']));
    }
}
