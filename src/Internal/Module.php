<?php

declare(strict_types=1);

namespace KayCue\Internal;

use FFI;
use FFI\CData;

/**
 * kaycue.wasm as machine code. All instances share it.
 *
 * @internal
 */
final class Module
{
    /** @var array<string, self> */
    private static array $shared = [];

    private ?CData $engine = null;
    private ?CData $module = null;

    /** Compiles the file once for each script or web request. */
    public static function shared(?string $library, ?string $cacheDir): self
    {
        $key = json_encode([$library, $cacheDir], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE);
        $module = self::$shared[$key] ?? null;
        if ($module === null || $module->module === null) {
            $module = new self(new Wasmtime($library), dirname(__DIR__, 2) . '/kaycue.wasm', $cacheDir);
            self::$shared[$key] = $module;
        }
        return $module;
    }

    public function __construct(public readonly Wasmtime $wasmtime, string $file, ?string $cacheDir = null)
    {
        $wasm = file_get_contents($file);
        if ($wasm === false) {
            throw new \RuntimeException("KayCue cannot read '{$file}'.");
        }
        $ffi = $wasmtime->ffi;
        $config = $ffi->wasm_config_new();
        // Without this, Wasmtime replaces signal handlers of the PHP process.
        $ffi->wasmtime_config_signals_based_traps_set($config, false);
        if (PHP_OS_FAMILY === 'Windows') {
            // The threads would not survive that PHP unloads the library after each web request.
            $ffi->wasmtime_config_parallel_compilation_set($config, false);
        }
        // This also frees the configuration.
        $this->engine = $ffi->wasm_engine_new_with_config($config);
        try {
            $this->module = $cacheDir === null ? $this->compile($wasm) : $this->loadCached($wasm, new Cache($cacheDir));
        } catch (\Throwable $error) {
            // PHP does not call the destructor if the constructor fails.
            $this->__destruct();
            throw $error;
        }
    }

    public function __destruct()
    {
        if ($this->module !== null) {
            $this->wasmtime->ffi->wasmtime_module_delete($this->module);
            $this->module = null;
        }
        if ($this->engine !== null) {
            $this->wasmtime->ffi->wasm_engine_delete($this->engine);
            $this->engine = null;
        }
    }

    public function engine(): CData
    {
        return $this->engine ?? throw new \LogicException('The module is closed.');
    }

    public function module(): CData
    {
        return $this->module ?? throw new \LogicException('The module is closed.');
    }

    private function compile(string $wasm): CData
    {
        $module = $this->wasmtime->allocate('wasmtime_module_t *');
        $this->wasmtime->check($this->wasmtime->ffi->wasmtime_module_new($this->engine, $wasm, strlen($wasm), FFI::addr($module)));
        return $module;
    }

    private function loadCached(string $wasm, Cache $cache): CData
    {
        // The code depends on kaycue.wasm and on the library. Wasmtime itself checks that the code fits its
        // major version, its settings, and the processor.
        $library = $this->wasmtime->path;
        $key = hash('xxh128', $wasm . json_encode([$library, filesize($library), filemtime($library)], JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE));

        $code = $cache->read($key);
        if ($code !== null) {
            $module = $this->wasmtime->allocate('wasmtime_module_t *');
            try {
                $this->wasmtime->check($this->wasmtime->ffi->wasmtime_module_deserialize($this->engine, $code, strlen($code), FFI::addr($module)));
                return $module;
            } catch (\RuntimeException) {
                // For example, the application moved to a different processor. Compile it again.
            }
        }

        $module = $this->compile($wasm);
        try {
            $bytes = $this->wasmtime->allocate('wasm_byte_vec_t');
            $this->wasmtime->check($this->wasmtime->ffi->wasmtime_module_serialize($module, FFI::addr($bytes)));
            $cache->write($key, $this->wasmtime->takeBytes($bytes));
        } catch (\Throwable $error) {
            $this->wasmtime->ffi->wasmtime_module_delete($module);
            throw $error;
        }
        return $module;
    }
}
