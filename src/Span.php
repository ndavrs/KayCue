<?php

declare(strict_types=1);

namespace KayCue;

/** A range of byte offsets in the query, as in `substr`, from `start` up to but not including `end`. */
final readonly class Span
{
    public function __construct(public int $start, public int $end) {}
}
