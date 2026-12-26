<?php

declare(strict_types=1);

namespace KayCue\Internal;

/**
 * Downloads the Wasmtime library.
 *
 * @internal
 */
final class Installer
{
    /** The SHA-256 hashes of the official release files, calculated after a download from GitHub over HTTPS. */
    private const ARCHIVES = [
        'x86_64-linux-c-api.tar.xz' => '90dc896b79480ac4725cad43cb2a3b9173eaf7501e3bdae919dc1c285723455c',
        'aarch64-linux-c-api.tar.xz' => '2c2407ed739838156898a7b07f66ff79785a50ecf05340e942b3ea5f29057423',
        'x86_64-musl-c-api.tar.xz' => 'e5582b14fa50da122321c42cb3d51c6d2d321ccd49e04aa184fa70de51d129d1',
        'aarch64-musl-c-api.tar.xz' => 'cd028a58b77486ee628033aa02be77965f7e91b3105eb089db22afcefa3938d8',
        'x86_64-macos-c-api.tar.xz' => '6003b71bfc41a1bc9ca327e14c45236206438ff8f2124c0b8a9d5ad8bbbfa3ee',
        'aarch64-macos-c-api.tar.xz' => '68d78134443917d4b57c32c5c899f48a78d0c0916c82f12e448ee52ada45876d',
        'x86_64-windows-c-api.zip' => '80895ddec6efef0d59efb3ea0cb5faac0d726d3c48f7e7fe800d0820bfbbfbdd',
        'aarch64-windows-c-api.zip' => '8c16880f75e37093aea412f34b2464ff968a712bef676f07ac1b02e6ce6a9ab6',
    ];

    /** The end of the name of the archive for this computer. */
    public static function platform(): string
    {
        $machine = match (strtolower(php_uname('m'))) {
            'x86_64', 'amd64' => 'x86_64',
            'aarch64', 'arm64' => 'aarch64',
            default => throw new \RuntimeException('There is no Wasmtime library for the processor ' . php_uname('m') . '.'),
        };
        // Alpine Linux uses musl instead of glibc, and PHP itself has it in memory.
        $isMusl = static fn(): bool => str_contains((string) file_get_contents('/proc/self/maps'), 'ld-musl-');
        return $machine . match (PHP_OS_FAMILY) {
            'Linux' => $isMusl() ? '-musl-c-api.tar.xz' : '-linux-c-api.tar.xz',
            'Darwin' => '-macos-c-api.tar.xz',
            'Windows' => '-windows-c-api.zip',
            default => throw new \RuntimeException('There is no Wasmtime library for ' . PHP_OS_FAMILY . '.'),
        };
    }

    public static function url(string $platform): string
    {
        $version = Wasmtime::VERSION;
        return "https://github.com/bytecodealliance/wasmtime/releases/download/v{$version}/wasmtime-v{$version}-{$platform}";
    }

    /**
     * Installs the library at the path `$target`.
     *
     * @param string|null $archive an archive that was downloaded earlier, or null to download it
     */
    public static function install(string $platform, ?string $archive, string $target): void
    {
        $hash = self::ARCHIVES[$platform];
        $directory = dirname($target);
        // The files stay in a directory that only the current user can open until they are checked.
        $temporary = "{$directory}/tmp-" . bin2hex(random_bytes(8));
        if ((!is_dir($directory) && !mkdir($directory, 0o755, true)) || !mkdir($temporary, 0o700)) {
            throw new \RuntimeException("Cannot create '{$temporary}'.");
        }
        try {
            $copy = "{$temporary}/{$platform}";
            if ($archive === null) {
                self::download(self::url($platform), $copy);
            } elseif (!copy($archive, $copy)) {
                throw new \RuntimeException("Cannot read '{$archive}'.");
            }
            $actual = (string) hash_file('sha256', $copy);
            if (!hash_equals($hash, $actual)) {
                throw new \RuntimeException("The SHA-256 of the archive is {$actual}, but it must be {$hash}. Nothing was installed.");
            }
            $extension = pathinfo($target, PATHINFO_EXTENSION);
            $file = preg_replace('/\.(tar\.xz|zip)$/', '', 'wasmtime-v' . Wasmtime::VERSION . "-{$platform}")
                . '/lib/' . ($extension === 'dll' ? 'wasmtime.dll' : "libwasmtime.{$extension}");
            self::extract($copy, $file, $temporary);
            chmod("{$temporary}/{$file}", 0o644);
            if (!rename("{$temporary}/{$file}", $target)) {
                throw new \RuntimeException("Cannot write '{$target}'.");
            }
        } finally {
            self::remove($temporary);
        }
    }

    private static function download(string $url, string $path): void
    {
        if (!extension_loaded('curl')) {
            throw new \RuntimeException("The PHP extension 'curl' is not available. Download {$url} yourself, and then run `kaycue-install <file>`.");
        }
        $file = fopen($path, 'xb');
        $curl = curl_init($url);
        if ($file === false || $curl === false) {
            throw new \RuntimeException("Cannot write '{$path}'.");
        }
        curl_setopt_array($curl, [
            CURLOPT_FILE => $file,
            CURLOPT_FOLLOWLOCATION => true,
            // This also applies to redirects.
            CURLOPT_PROTOCOLS => CURLPROTO_HTTPS,
            CURLOPT_REDIR_PROTOCOLS => CURLPROTO_HTTPS,
            CURLOPT_FAILONERROR => true,
            CURLOPT_CONNECTTIMEOUT => 30,
        ]);
        $success = curl_exec($curl);
        fclose($file);
        if ($success === false) {
            throw new \RuntimeException("Cannot download {$url}: " . curl_error($curl));
        }
    }

    /** PHP cannot read .tar.xz files. The `tar` of Windows and macOS also reads .zip files. */
    private static function extract(string $archive, string $file, string $directory): void
    {
        // Without `o`, root would give the file to the user ID that is in the archive.
        $process = proc_open(['tar', '-xof', $archive, '-C', $directory, $file], [], $pipes);
        if ($process === false || proc_close($process) !== 0) {
            throw new \RuntimeException('Cannot extract the archive. This needs the programs `tar` and, on Linux, `xz`.');
        }
    }

    private static function remove(string $directory): void
    {
        $files = new \RecursiveIteratorIterator(
            new \RecursiveDirectoryIterator($directory, \FilesystemIterator::SKIP_DOTS),
            \RecursiveIteratorIterator::CHILD_FIRST,
        );
        /** @var \SplFileInfo $file */
        foreach ($files as $file) {
            $file->isDir() && !$file->isLink() ? rmdir($file->getPathname()) : unlink($file->getPathname());
        }
        rmdir($directory);
    }
}
