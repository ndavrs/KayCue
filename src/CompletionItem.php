<?php

declare(strict_types=1);

namespace KayCue;

/** One suggestion. */
final readonly class CompletionItem
{
    /**
     * @param string $insertText the text to insert, which has quotes if the name needs them
     * @param string $kind `table`, `column`, `operator`, `function`, `aggregate`, or `keyword`
     */
    public function __construct(
        public string $label,
        public string $insertText,
        public string $kind,
        public string $detail,
        public string $documentation,
    ) {}
}
