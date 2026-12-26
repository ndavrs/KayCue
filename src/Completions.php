<?php

declare(strict_types=1);

namespace KayCue;

/** The suggestions at a position. */
final readonly class Completions
{
    /**
     * @param Span $replace the text that the chosen item replaces
     * @param list<CompletionItem> $items
     */
    public function __construct(public Span $replace, public array $items) {}
}
