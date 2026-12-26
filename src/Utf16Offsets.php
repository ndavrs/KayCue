<?php

declare(strict_types=1);

namespace KayCue;

/**
 * Converts between byte offsets, which PHP uses, and UTF-16 offsets, which JavaScript uses.
 *
 * All positions in this package's API are byte offsets. Use this class if an editor in a browser
 * sends a cursor position, or receives a {@see Span}.
 */
final class Utf16Offsets
{
    /** The text, in which each byte that is not valid UTF-8 is replaced by the control character U+001A. */
    public readonly string $text;

    // The last position. The next one is usually close to it.
    private int $byte = 0;
    private int $utf16 = 0;

    public function __construct(string $text)
    {
        if (preg_match('//u', $text) !== 1) {
            // Matches a valid character of several bytes, or else one invalid byte. The replacement is
            // one byte long, so all offsets stay the same.
            $text = (string) preg_replace_callback(
                '/[\xC2-\xDF][\x80-\xBF]
                | \xE0[\xA0-\xBF][\x80-\xBF] | [\xE1-\xEC\xEE\xEF][\x80-\xBF]{2} | \xED[\x80-\x9F][\x80-\xBF]
                | \xF0[\x90-\xBF][\x80-\xBF]{2} | [\xF1-\xF3][\x80-\xBF]{3} | \xF4[\x80-\x8F][\x80-\xBF]{2}
                | [\x80-\xFF]/x',
                static fn(array $match): string => strlen($match[0]) === 1 ? "\x1A" : $match[0],
                $text,
            );
        }
        $this->text = $text;
    }

    /** An offset inside a character becomes the start of that character. */
    public function toUtf16(int $byte): int
    {
        self::check($byte);
        $this->moveTo(fn(): int => $byte <=> $this->byte);
        // An offset after the end stays the same distance after the end.
        return $byte > strlen($this->text) ? $byte - ($this->byte - $this->utf16) : $this->utf16;
    }

    /** An offset inside a character becomes the start of that character. */
    public function toByte(int $utf16): int
    {
        self::check($utf16);
        $this->moveTo(fn(): int => $utf16 <=> $this->utf16);
        return $this->byte === strlen($this->text) ? $this->byte + $utf16 - $this->utf16 : $this->byte;
    }

    private static function check(int $offset): void
    {
        if ($offset < 0) {
            throw new \ValueError('The offset must not be negative.');
        }
    }

    /**
     * Moves to the last character that is not after the target, or to the end.
     *
     * @param \Closure(): int $direction less than, equal to, or greater than zero
     */
    private function moveTo(\Closure $direction): void
    {
        $length = strlen($this->text);
        while ($direction() > 0 && $this->byte < $length) {
            $lead = ord($this->text[$this->byte]);
            $this->byte += $lead < 0x80 ? 1 : ($lead < 0xE0 ? 2 : ($lead < 0xF0 ? 3 : 4));
            $this->utf16 += $lead < 0xF0 ? 1 : 2;
        }
        while ($direction() < 0) {
            do {
                $lead = ord($this->text[--$this->byte]);
            } while ($lead >= 0x80 && $lead < 0xC0);
            $this->utf16 -= $lead < 0xF0 ? 1 : 2;
        }
    }
}
