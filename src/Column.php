<?php

declare(strict_types=1);

namespace KayCue;

/** A column of a query's result. */
final readonly class Column
{
    /** @param string $type `bool`, `long`, `real`, `string`, `datetime`, `timespan` (a whole number of microseconds), or `dynamic` (JSON text) */
    public function __construct(public string $name, public string $type) {}
}
