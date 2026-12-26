<?php

declare(strict_types=1);

namespace KayCue;

/** SQL for the application to run. The README explains how to bind the values with each driver. */
final readonly class CompiledQuery
{
    /**
     * @param list<bool|int|float|string> $params the values to bind, in order
     * @param list<Column> $columns the columns of the result
     */
    public function __construct(public string $sql, public array $params, public array $columns) {}
}
