<?php

declare(strict_types=1);

namespace KayCue;

/** SQL for the application to run. The README explains how to bind the values with each driver. */
final readonly class CompiledQuery
{
    /**
     * @param list<bool|int|float|string> $params the values to bind, in order
     * @param list<Column> $columns the columns of the result
     * @param Column|null $key The column that identifies the table row behind each result row. The database
     *     returns it as one more column after `$columns`, and the user did not ask for it, so do not show it. Its
     *     name can differ between queries. It is null if the table has no `key`, and after `summarize`, `distinct`,
     *     and `count`.
     */
    public function __construct(public string $sql, public array $params, public array $columns, public ?Column $key = null) {}
}
