<?php

declare(strict_types=1);

namespace KayCue\Internal;

use KayCue\ConfigException;

/**
 * Exchanges messages with the core, as `PROTOCOL.md` describes.
 *
 * @internal
 */
final class Core
{
    private ?Instance $instance = null;

    /** @param string $tables the schema as JSON */
    public function __construct(
        private readonly string $tables,
        private readonly ?string $library,
        private readonly ?string $cacheDir,
    ) {
        $this->instance = $this->start();
    }

    /**
     * @param array<string, mixed> $request
     * @param string|null $access the access rules as JSON
     * @return array<mixed>
     */
    public function call(array $request, ?string $access = null): array
    {
        $json = json_encode($request, JSON_THROW_ON_ERROR);
        if ($access !== null) {
            $json = substr($json, 0, -1) . ',"access":' . $access . '}';
        }

        // Nothing else can use the instance during the call, not even a signal handler or a destructor.
        // If the call fails, the state of the instance is unknown, so it is not put back, and the next
        // call starts a new one.
        $instance = $this->instance;
        $this->instance = null;
        if ($instance === null || $instance->isClosed()) {
            $instance = $this->start();
        }
        $response = self::send($instance, $json);
        $this->instance = $instance;

        return self::checkConfig($response);
    }

    private function start(): Instance
    {
        $instance = new Instance(Module::shared($this->library, $this->cacheDir));
        self::checkConfig(self::send($instance, '{"method":"setSchema","tables":' . $this->tables . '}'));
        return $instance;
    }

    /** @return array<mixed> */
    private static function send(Instance $instance, string $request): array
    {
        $response = json_decode($instance->call($request), true, flags: JSON_THROW_ON_ERROR);
        if (!is_array($response)) {
            throw new \RuntimeException('The KayCue core sent an unknown response.');
        }
        return $response;
    }

    /**
     * @param array<mixed> $response
     * @return array<mixed>
     */
    private static function checkConfig(array $response): array
    {
        if (isset($response['configError'])) {
            throw new ConfigException(is_string($response['configError']) ? $response['configError'] : 'Unknown error.');
        }
        return $response;
    }

    /** Two objects must not share an instance. */
    private function __clone() {}
}
