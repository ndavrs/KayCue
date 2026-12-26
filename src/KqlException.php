<?php

declare(strict_types=1);

namespace KayCue;

/** The user's query has errors. */
final class KqlException extends \Exception
{
    /** @param list<Diagnostic> $diagnostics */
    public function __construct(public readonly array $diagnostics)
    {
        parent::__construct(implode("\n", array_map(static fn(Diagnostic $d): string => $d->message, $diagnostics)));
    }
}
