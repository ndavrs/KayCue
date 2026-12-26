<?php

declare(strict_types=1);

namespace KayCue\Internal;

use FFI;
use FFI\CData;
use KayCue\ConfigException;

/**
 * The Wasmtime C library, which runs WebAssembly.
 *
 * @internal
 */
final readonly class Wasmtime
{
    /** This is a long-term support version, which gets security fixes until August 2028. */
    public const VERSION = '48.0.12';

    private const RTLD_NOW = 2;

    public FFI $ffi;
    /** The path of the library. */
    public string $path;

    public function __construct(?string $path)
    {
        if (PHP_INT_SIZE < 8) {
            throw new ConfigException('KayCue needs a 64-bit version of PHP.');
        }
        if (!extension_loaded('ffi')) {
            throw new ConfigException("KayCue needs PHP's FFI extension. Install and enable it.");
        }
        $this->path = $path ?? self::defaultPath();
        // A plain name would make the system search for the library, possibly in the current directory.
        if (!is_file($this->path) || !str_contains($this->path, DIRECTORY_SEPARATOR)) {
            throw new ConfigException(
                "The Wasmtime library '{$this->path}' does not exist. Run `vendor/bin/kaycue-install`, or give KayCue the full path in 'library'.",
            );
        }
        try {
            $this->ffi = FFI::cdef((string) file_get_contents(__DIR__ . '/wasmtime.h'), $this->path);
            if (PHP_OS_FAMILY !== 'Windows') {
                // PHP closes the library after each web request, but the library's threads can still run its
                // code. Opening it once more keeps it in memory.
                FFI::cdef('void *dlopen(const char *, int);')->dlopen($this->path, self::RTLD_NOW);
            }
        } catch (FFI\Exception $error) {
            throw new ConfigException(
                "KayCue cannot load '{$this->path}': {$error->getMessage()} On a web server, 'ffi.enable' in php.ini must allow it. See 'Set up a web server' in KayCue's README.",
                previous: $error,
            );
        }
    }

    /** Where `kaycue-install` puts the library. */
    public static function defaultPath(): string
    {
        $extension = match (PHP_OS_FAMILY) {
            'Windows' => 'dll',
            'Darwin' => 'dylib',
            default => 'so',
        };
        return dirname(__DIR__, 2) . DIRECTORY_SEPARATOR . 'lib' . DIRECTORY_SEPARATOR . 'wasmtime-' . self::VERSION . ".{$extension}";
    }

    /** Creates a C value that PHP frees. */
    public function allocate(string $type): CData
    {
        return $this->ffi->new($type) ?? throw new \LogicException("Cannot create '{$type}'.");
    }

    /** Frees an error or a trap, and throws it as an exception. */
    public function check(?CData $error, ?CData $trap = null): void
    {
        if ($error !== null) {
            $kind = 'wasmtime_error';
        } elseif ($trap !== null && !FFI::isNull($trap)) {
            [$kind, $error] = ['wasm_trap', $trap];
        } else {
            return;
        }
        $message = $this->allocate('wasm_byte_vec_t');
        $this->ffi->{"{$kind}_message"}($error, FFI::addr($message));
        $this->ffi->{"{$kind}_delete"}($error);
        throw new \RuntimeException('WebAssembly failed: ' . rtrim($this->takeBytes($message), "\0"));
    }

    /** Copies bytes that the library allocated, and frees them. */
    public function takeBytes(CData $bytes): string
    {
        $copy = $bytes->size === 0 ? '' : FFI::string($bytes->data, $bytes->size);
        $this->ffi->wasm_byte_vec_delete(FFI::addr($bytes));
        return $copy;
    }
}
