<?php

declare(strict_types=1);

namespace KayCue\Internal;

use FFI;
use KayCue\ConfigException;

/**
 * Stores compiled machine code. Wasmtime runs this code without checking it, so nobody except the PHP
 * user and root may be able to change it.
 *
 * @internal
 */
final readonly class Cache
{
    private int $user;
    private string $directory;

    public function __construct(string $directory)
    {
        if (PHP_OS_FAMILY === 'Windows') {
            throw new ConfigException("KayCue does not support 'cacheDir' on Windows, because PHP cannot check who can write to a directory there.");
        }
        // For an empty string, realpath returns the current directory.
        $path = $directory === '' ? false : realpath($directory);
        if ($path === false || !is_dir($path)) {
            throw new ConfigException("The cache directory '{$directory}' does not exist.");
        }
        $this->directory = $path;
        $this->user = FFI::cdef('unsigned int geteuid(void);')->geteuid();
        clearstatcache(true, $path);
        $this->checkOwner(stat($path), $path);
    }

    public function read(string $key): ?string
    {
        $path = $this->path($key);
        if (is_link($path) || !is_file($path)) {
            return null;
        }
        $file = fopen($path, 'rb');
        if ($file === false) {
            return null;
        }
        // This checks the open file, so nobody can replace it between the check and the use.
        $this->checkOwner(fstat($file), $path);
        $code = stream_get_contents($file);
        fclose($file);
        return $code === false ? null : $code;
    }

    public function write(string $key, string $code): void
    {
        if (!is_writable($this->directory)) {
            throw new ConfigException("The user that runs PHP cannot write to the cache directory '{$this->directory}'.");
        }
        // This creates a file that only the current user can read or write.
        $temporary = tempnam($this->directory, 'tmp');
        if ($temporary === false) {
            return;
        }
        // Renaming is atomic, so another process never reads an incomplete file.
        if (file_put_contents($temporary, $code) !== strlen($code) || !rename($temporary, $this->path($key))) {
            unlink($temporary);
        }
    }

    private function path(string $key): string
    {
        return "{$this->directory}/kaycue-{$key}.bin";
    }

    /** @param array<int|string, int>|false $stat */
    private function checkOwner(array|false $stat, string $path): void
    {
        if ($stat === false || !in_array($stat['uid'], [0, $this->user], true)) {
            throw new ConfigException("'{$path}' must belong to the user that runs PHP, or to root, because it contains executable code.");
        }
        if (($stat['mode'] & 0o022) !== 0) {
            throw new ConfigException("Only the owner may have write access to '{$path}', because it contains executable code. Use `chmod go-w`.");
        }
    }
}
