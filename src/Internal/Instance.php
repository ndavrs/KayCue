<?php

declare(strict_types=1);

namespace KayCue\Internal;

use FFI;
use FFI\CData;

/**
 * A running copy of kaycue.wasm. After any exception, it must not be used again.
 *
 * @internal
 */
final class Instance
{
    private const EXTERN_FUNC = 0;
    private const EXTERN_MEMORY = 3;
    private const VALUE_I32 = 0;

    private readonly Wasmtime $wasmtime;
    private readonly FFI $ffi;
    private ?CData $store;
    private readonly CData $context;
    private readonly CData $instance;
    private readonly CData $memory;
    private readonly CData $reserve;
    private readonly CData $call;
    private readonly CData $response;

    public function __construct(Module $module)
    {
        $this->wasmtime = $module->wasmtime;
        $this->ffi = $ffi = $module->wasmtime->ffi;
        $this->store = $ffi->wasmtime_store_new($module->engine(), null, null);
        try {
            $this->context = $ffi->wasmtime_store_context($this->store);
            $this->instance = $this->wasmtime->allocate('wasmtime_instance_t');
            $trap = $this->wasmtime->allocate('wasm_trap_t *');
            $error = $ffi->wasmtime_instance_new($this->context, $module->module(), null, 0, FFI::addr($this->instance), FFI::addr($trap));
            $this->wasmtime->check($error, $trap);
            $this->memory = $this->export('memory', self::EXTERN_MEMORY);
            $this->reserve = $this->export('kaycue_reserve', self::EXTERN_FUNC);
            $this->call = $this->export('kaycue_call', self::EXTERN_FUNC);
            $this->response = $this->export('kaycue_response', self::EXTERN_FUNC);
        } catch (\Throwable $error) {
            // PHP does not call the destructor if the constructor fails.
            $this->__destruct();
            throw $error;
        }
    }

    public function __destruct()
    {
        if ($this->store !== null) {
            $this->ffi->wasmtime_store_delete($this->store);
            $this->store = null;
        }
    }

    /** When a script ends, PHP can call this object's destructor before the destructors of the application. */
    public function isClosed(): bool
    {
        return $this->store === null;
    }

    /** Sends one message and returns the response. */
    public function call(string $request): string
    {
        $length = strlen($request);
        $address = $this->invoke($this->reserve, $length);
        FFI::memcpy($this->view($address, $length), $request, $length);
        $length = $this->invoke($this->call);
        $address = $this->invoke($this->response);
        return FFI::string($this->view($address, $length), $length);
    }

    /** Memory can move in each call, so this must run again after each call. */
    private function view(int $address, int $length): CData
    {
        $memory = FFI::addr($this->memory->of->memory);
        if ($address + $length > $this->ffi->wasmtime_memory_data_size($this->context, $memory)) {
            throw new \RuntimeException('The KayCue core returned an address outside of its memory.');
        }
        return $this->ffi->wasmtime_memory_data($this->context, $memory) + $address;
    }

    /** @return int<0, max> */
    private function invoke(CData $function, ?int $argument = null): int
    {
        $argumentValue = $this->wasmtime->allocate('wasmtime_val_t');
        $argumentValue->kind = self::VALUE_I32;
        $argumentValue->of->u32 = $argument ?? 0;
        $result = $this->wasmtime->allocate('wasmtime_val_t');
        $trap = $this->wasmtime->allocate('wasm_trap_t *');
        $error = $this->ffi->wasmtime_func_call(
            $this->context,
            FFI::addr($function->of->func),
            FFI::addr($argumentValue),
            $argument === null ? 0 : 1,
            FFI::addr($result),
            1,
            FFI::addr($trap),
        );
        $this->wasmtime->check($error, $trap);
        return $result->of->u32;
    }

    private function export(string $name, int $kind): CData
    {
        $export = $this->wasmtime->allocate('wasmtime_extern_t');
        $found = $this->ffi->wasmtime_instance_export_get($this->context, FFI::addr($this->instance), $name, strlen($name), FFI::addr($export));
        if (!$found || $export->kind !== $kind) {
            throw new \RuntimeException("The WebAssembly file does not export '{$name}'.");
        }
        return $export;
    }
}
