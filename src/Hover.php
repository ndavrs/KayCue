<?php

declare(strict_types=1);

namespace KayCue;

/** A description of one word in a query. */
final readonly class Hover
{
    public function __construct(public Span $span, public string $title, public string $documentation) {}
}
