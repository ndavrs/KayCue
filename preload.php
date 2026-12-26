<?php

// Loads KayCue when PHP-FPM starts. PHP then allows KayCue to use FFI in web requests, but no other
// code. Set this file as `opcache.preload` in php.ini, or require it in your own preload script.

declare(strict_types=1);

foreach ([...glob(__DIR__ . '/src/*.php') ?: [], ...glob(__DIR__ . '/src/Internal/*.php') ?: []] as $file) {
    opcache_compile_file($file);
}
