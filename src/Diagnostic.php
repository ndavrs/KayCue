<?php

declare(strict_types=1);

namespace KayCue;

/** An error in a query. */
final readonly class Diagnostic
{
    /**
     * @param string $code a stable identifier, such as `unknown_column`
     * @param string $message an explanation for the person who wrote the query
     */
    public function __construct(public string $code, public string $message, public Span $span) {}
}
